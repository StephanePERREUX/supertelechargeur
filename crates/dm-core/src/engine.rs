use std::collections::{BTreeSet, VecDeque};
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use reqwest::header::{
    ACCEPT_ENCODING, CONTENT_DISPOSITION, CONTENT_RANGE, ETAG, IF_RANGE, LAST_MODIFIED, RANGE,
};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::fs::{self, OpenOptions};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::filename;
use crate::limiter::RateLimiter;
use crate::{dash, ftp, hls, torrent};

const MAX_CONNECTIONS: usize = 32;
/// Below this size an extra connection costs more than it saves.
const MIN_SEGMENT: u64 = 1024 * 1024;
const STATE_SAVE_INTERVAL: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("unexpected HTTP status {0}")]
    Status(StatusCode),
    #[error("the remote file changed, or the server stopped honouring range requests")]
    RemoteChanged,
    #[error("the server closed the connection before sending the whole file")]
    Truncated,
    #[error("download cancelled")]
    Cancelled,
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    Checksum { expected: String, actual: String },
    #[error("ffmpeg is needed for this video, and it is not installed")]
    FfmpegMissing,
    #[error("this site cannot be explored: {0}")]
    Grab(String),
    #[error("BitTorrent error: {0}")]
    Torrent(String),
    #[error("FTP error: {0}")]
    Ftp(String),
    #[error("this stream cannot be downloaded: {0}")]
    Stream(String),
    #[error("cannot extract the archive: {0}")]
    Archive(String),
    #[error("cannot check for updates: {0}")]
    Update(String),
    #[error("a download task crashed: {0}")]
    Task(#[from] tokio::task::JoinError),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone)]
pub struct DownloadOptions {
    pub url: String,
    /// Directory the file is saved in (created if missing).
    pub dir: PathBuf,
    /// Overrides the name suggested by the server / URL.
    pub file_name: Option<String>,
    /// Number of parallel connections (clamped to 1..=32).
    pub connections: usize,
    /// Consecutive failed attempts tolerated per segment before giving up.
    pub max_retries: u32,
    /// Extra request headers (Cookie, Referer, Authorization, ...).
    pub headers: Vec<(String, String)>,
    /// Expected SHA-256 of the finished file, in hexadecimal.
    pub sha256: Option<String>,
    /// Shared bandwidth cap; share one limiter between downloads for a global cap.
    pub limiter: Option<Arc<RateLimiter>>,
    /// BitTorrent: peers to contact besides those found for the torrent.
    pub peers: Vec<std::net::SocketAddr>,
    /// BitTorrent: look for peers (trackers, DHT, local network). Without
    /// it only `peers` are used.
    pub torrent_discovery: bool,
    /// BitTorrent: the files of the torrent to download, by position in
    /// [`crate::torrent_contents`]; `None` for all of them.
    pub only_files: Option<Vec<usize>>,
    /// BitTorrent: cap on what is sent to other peers, in bytes per second;
    /// 0 for none.
    pub upload_limit: u64,
    /// BitTorrent: where to accept connections from other peers, `None` to
    /// only connect outwards. On an unspecified address the router is asked
    /// (UPnP) to let them through.
    pub torrent_listen: Option<std::net::SocketAddr>,
    /// BitTorrent: keep sharing once the download is complete.
    pub seed: Option<Seed>,
}

/// How a finished torrent goes on being shared. The download itself returns
/// as soon as the data is there; sharing carries on in the background, and
/// [`Progress::is_seeding`] tells while it lasts.
#[derive(Debug, Clone)]
pub struct Seed {
    /// Stop once this much has been sent, as a percentage of what was
    /// downloaded; 0 to go on until told to stop.
    pub ratio_percent: u32,
    /// Cancel it to stop sharing.
    pub stop: CancellationToken,
}

impl DownloadOptions {
    pub fn new(url: impl Into<String>, dir: impl Into<PathBuf>) -> Self {
        Self {
            url: url.into(),
            dir: dir.into(),
            file_name: None,
            connections: 8,
            max_retries: 8,
            headers: Vec::new(),
            sha256: None,
            limiter: None,
            peers: Vec::new(),
            torrent_discovery: true,
            only_files: None,
            upload_limit: 0,
            torrent_listen: None,
            seed: None,
        }
    }

    fn get(&self, client: &Client) -> RequestBuilder {
        self.get_url(client, &self.url)
    }

    /// A request for `url` carrying this download's extra headers.
    pub(crate) fn get_url(&self, client: &Client, url: &str) -> RequestBuilder {
        let mut request = client.get(url).header(ACCEPT_ENCODING, "identity");
        for (name, value) in &self.headers {
            request = request.header(name.as_str(), value.as_str());
        }
        request
    }
}

/// Live counters a front-end can poll from any thread.
#[derive(Debug, Default)]
pub struct Progress {
    downloaded: AtomicU64,
    total: AtomicU64,
    path: Mutex<Option<PathBuf>>,
    upload_speed: AtomicU64,
    seeding: std::sync::atomic::AtomicBool,
}

impl Progress {
    pub fn downloaded(&self) -> u64 {
        self.downloaded.load(Ordering::Relaxed)
    }

    /// `None` until the size is known, or when the server does not announce it.
    pub fn total(&self) -> Option<u64> {
        match self.total.load(Ordering::Relaxed) {
            0 => None,
            n => Some(n),
        }
    }

    pub(crate) fn add(&self, bytes: u64) -> u64 {
        self.downloaded.fetch_add(bytes, Ordering::Relaxed) + bytes
    }

    pub(crate) fn set_downloaded(&self, bytes: u64) {
        self.downloaded.store(bytes, Ordering::Relaxed);
    }

    pub(crate) fn set_total(&self, total: u64) {
        self.total.store(total, Ordering::Relaxed);
    }

    pub(crate) fn set_path(&self, path: &Path) {
        *self.path.lock().unwrap() = Some(path.to_owned());
    }

    /// Bytes per second being sent to other peers (BitTorrent only).
    pub fn upload_speed(&self) -> u64 {
        self.upload_speed.load(Ordering::Relaxed)
    }

    pub(crate) fn set_upload_speed(&self, speed: u64) {
        self.upload_speed.store(speed, Ordering::Relaxed);
    }

    /// Whether a finished torrent is still being shared with other peers.
    pub fn is_seeding(&self) -> bool {
        self.seeding.load(Ordering::Relaxed)
    }

    pub(crate) fn set_seeding(&self, seeding: bool) {
        self.seeding.store(seeding, Ordering::Relaxed);
    }

    /// Where the finished file will be; `None` until the name has been settled.
    pub fn path(&self) -> Option<PathBuf> {
        self.path.lock().unwrap().clone()
    }
}

/// A client with sane timeouts; a stalled connection errors out and is retried.
pub fn default_client() -> Result<Client> {
    client_with_proxy("")
}

/// A client that sends everything through `proxy` (`http://host:port`,
/// `socks5://host:port`); with an empty string, the system's settings apply.
pub fn client_with_proxy(proxy: &str) -> Result<Client> {
    let mut builder = Client::builder()
        .user_agent(concat!("dm/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(20))
        .read_timeout(Duration::from_secs(30));
    if !proxy.trim().is_empty() {
        builder = builder.proxy(reqwest::Proxy::all(proxy.trim())?);
    }
    Ok(builder.build()?)
}

/// Whether a failed download's message means ffmpeg has to be installed.
pub fn is_ffmpeg_missing(message: &str) -> bool {
    message == Error::FfmpegMissing.to_string()
}

/// Deletes the partial data an unfinished download left next to `target`.
pub fn remove_partial(target: &Path) {
    let _ = std::fs::remove_file(part_path(target));
    let _ = std::fs::remove_file(state_path(target));
    let _ = std::fs::remove_dir_all(hls::parts_dir(target));
}

/// Downloads `opts.url` and returns the path of the finished file.
///
/// An interrupted download leaves `<name>.part` and `<name>.part.json` behind;
/// calling this again with the same URL and directory resumes from there.
pub async fn download(
    client: &Client,
    opts: &DownloadOptions,
    progress: Arc<Progress>,
    cancel: CancellationToken,
) -> Result<PathBuf> {
    if torrent::is_magnet(&opts.url) {
        let source = torrent::Source::Magnet(opts.url.clone());
        // Every piece of a torrent is checked against its own checksums.
        return torrent::download(source, opts, &progress, &cancel).await;
    }
    if let Some(file) = torrent::local_file(&opts.url) {
        let source = torrent::Source::File(tokio::fs::read(file).await?);
        return torrent::download(source, opts, &progress, &cancel).await;
    }
    if ftp::is_ftp(&opts.url) {
        let target = ftp::download(opts, &progress, &cancel).await?;
        return verified(target, opts).await;
    }
    // A busy server (429, 5xx) or a network hiccup is worth waiting out here
    // too, not only once the transfer has started.
    let mut failures = 0u32;
    let probe = loop {
        match probe(client, opts, &cancel).await {
            Ok(probe) => break probe,
            Err(e) if is_retryable(&e) && failures < opts.max_retries => failures += 1,
            Err(e) => return Err(e),
        }
        tokio::select! {
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            _ = tokio::time::sleep(backoff(failures)) => {}
        }
    };
    let content_type = probe.content_type.as_deref();
    if hls::is_playlist(&opts.url, content_type) {
        let target = hls::download(client, opts, &progress, &cancel).await?;
        return verified(target, opts).await;
    }
    if torrent::is_torrent_file(&opts.url, content_type) {
        let description = opts.get_url(client, &opts.url).send().await?;
        let bytes = description.error_for_status()?.bytes().await?.to_vec();
        let source = torrent::Source::File(bytes);
        return torrent::download(source, opts, &progress, &cancel).await;
    }
    if dash::is_manifest(&opts.url, content_type) {
        let target = dash::download(client, opts, &progress, &cancel).await?;
        return verified(target, opts).await;
    }
    let name = filename::sanitize(opts.file_name.as_deref().unwrap_or(&probe.name));
    fs::create_dir_all(&opts.dir).await?;
    progress
        .total
        .store(probe.total.unwrap_or(0), Ordering::Relaxed);

    let resumable_total = probe.total.filter(|&total| probe.ranged && total > 0);
    let (target, _claim, saved) = choose_target(
        &opts.dir.join(name),
        &opts.url,
        resumable_total,
        &probe.validator,
    );
    *progress.path.lock().unwrap() = Some(target.clone());

    match resumable_total {
        Some(total) => {
            let state = saved.unwrap_or_else(|| {
                State::fresh(&opts.url, total, probe.validator, opts.connections)
            });
            segmented(client, opts, &target, state, &progress, &cancel).await?;
        }
        None => single_stream(client, opts, &target, probe.total, &progress, &cancel).await?,
    }

    verified(target, opts).await
}

/// Checks the finished file against the expected checksum, if one was given.
async fn verified(target: PathBuf, opts: &DownloadOptions) -> Result<PathBuf> {
    if let Some(expected) = &opts.sha256 {
        verify_sha256(&target, expected).await?;
    }
    Ok(target)
}

// ---------------------------------------------------------------------------
// Probing

struct Probe {
    total: Option<u64>,
    ranged: bool,
    /// Strong ETag or Last-Modified, sent back as `If-Range`.
    validator: Option<String>,
    name: String,
    content_type: Option<String>,
}

/// Asks for the first byte only: a 206 answer proves range support and gives
/// the total size, which a HEAD request often does not.
async fn probe(
    client: &Client,
    opts: &DownloadOptions,
    cancel: &CancellationToken,
) -> Result<Probe> {
    let request = opts.get(client).header(RANGE, "bytes=0-0").send();
    let resp = tokio::select! {
        _ = cancel.cancelled() => return Err(Error::Cancelled),
        r = request => r?,
    };
    let (total, ranged) = match resp.status() {
        StatusCode::PARTIAL_CONTENT => match content_range_total(&resp) {
            Some(total) => (Some(total), true),
            None => (None, false),
        },
        s if s.is_success() => (resp.content_length(), false),
        s => return Err(Error::Status(s)),
    };
    let header = |name| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let validator = header(ETAG)
        .filter(|etag| !etag.starts_with("W/"))
        .or_else(|| header(LAST_MODIFIED));
    let name = header(CONTENT_DISPOSITION)
        .and_then(|v| filename::from_content_disposition(&v))
        .or_else(|| filename::from_url(resp.url()))
        .unwrap_or_default();
    Ok(Probe {
        total,
        ranged,
        validator,
        name,
        content_type: header(reqwest::header::CONTENT_TYPE),
    })
}

/// Parses the total out of `Content-Range: bytes 0-0/12345`.
fn content_range_total(resp: &Response) -> Option<u64> {
    let value = resp.headers().get(CONTENT_RANGE)?.to_str().ok()?;
    value.rsplit('/').next()?.trim().parse().ok()
}

// ---------------------------------------------------------------------------
// Choosing the target file

pub(crate) fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

pub(crate) fn part_path(target: &Path) -> PathBuf {
    with_suffix(target, ".part")
}

pub(crate) fn state_path(target: &Path) -> PathBuf {
    with_suffix(target, ".part.json")
}

/// Targets being written by a download of this process, so that two downloads
/// can never share a partial file.
static ACTIVE_TARGETS: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

pub(crate) struct Claim(PathBuf);

impl Claim {
    fn try_new(target: &Path) -> Option<Self> {
        let fresh = ACTIVE_TARGETS.lock().unwrap().insert(target.to_owned());
        fresh.then(|| Claim(target.to_owned()))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        ACTIVE_TARGETS.lock().unwrap().remove(&self.0);
    }
}

/// `name.ext`, then `name (1).ext`, `name (2).ext`, ...
fn numbered(path: &Path, n: u32) -> PathBuf {
    if n == 0 {
        return path.to_owned();
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    match path.extension() {
        Some(ext) => path.with_file_name(format!("{stem} ({n}).{}", ext.to_string_lossy())),
        None => path.with_file_name(format!("{stem} ({n})")),
    }
}

/// Walks the numbered candidates and stops at the first one that is either an
/// earlier attempt at this same URL (returned with its state when it can be
/// resumed, restarted in place otherwise) or entirely free. Finished files and
/// other downloads' partial files are never touched.
pub(crate) fn choose_target(
    candidate: &Path,
    url: &str,
    resumable_total: Option<u64>,
    validator: &Option<String>,
) -> (PathBuf, Claim, Option<State>) {
    for n in 0.. {
        let path = numbered(candidate, n);
        if path.exists() {
            continue;
        }
        let Some(claim) = Claim::try_new(&path) else {
            continue;
        };
        match State::read(&path) {
            Some(state) if state.url == url => {
                let resumable =
                    resumable_total.is_some_and(|t| state.is_coherent(&path, t, validator));
                return (path, claim, resumable.then_some(state));
            }
            Some(_) => {}
            None if part_path(&path).exists() || hls::parts_dir(&path).exists() => {}
            None => return (path, claim, None),
        }
    }
    unreachable!("an unused file name always exists")
}

// ---------------------------------------------------------------------------
// Persisted state

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Segment {
    start: u64,
    /// Inclusive. Shrinks when the segment is split.
    end: u64,
    /// Bytes safely written to disk.
    done: u64,
    /// Bytes a worker has committed to write; splits happen beyond this point.
    #[serde(skip)]
    claimed: u64,
}

impl Segment {
    fn len(&self) -> u64 {
        self.end - self.start + 1
    }

    fn is_finished(&self) -> bool {
        self.done >= self.len()
    }

    fn unclaimed(&self) -> u64 {
        self.len().saturating_sub(self.claimed)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct State {
    url: String,
    total: u64,
    validator: Option<String>,
    segments: Vec<Segment>,
}

impl State {
    fn fresh(url: &str, total: u64, validator: Option<String>, connections: usize) -> Self {
        let wanted = connections.clamp(1, MAX_CONNECTIONS) as u64;
        let count = wanted.min(total.div_ceil(MIN_SEGMENT)).max(1);
        let size = total.div_ceil(count);
        let segments = (0..count)
            .map(|i| (i * size, ((i + 1) * size).min(total)))
            .filter(|(start, end)| start < end)
            .map(|(start, end)| Segment {
                start,
                end: end - 1,
                done: 0,
                claimed: 0,
            })
            .collect();
        Self {
            url: url.to_owned(),
            total,
            validator,
            segments,
        }
    }

    /// Marks `target` as an unfinished download of `url` whose progress is
    /// kept elsewhere (a segmented stream).
    pub(crate) fn marker(url: &str) -> Self {
        Self {
            url: url.to_owned(),
            total: 0,
            validator: None,
            segments: Vec::new(),
        }
    }

    fn read(target: &Path) -> Option<Self> {
        let bytes = std::fs::read(state_path(target)).ok()?;
        let mut state: State = serde_json::from_slice(&bytes).ok()?;
        for segment in &mut state.segments {
            segment.claimed = segment.done;
        }
        Some(state)
    }

    /// Whether this state can be trusted to resume the remote file as it is
    /// now. Anything suspicious means "start over" rather than a corrupt file.
    fn is_coherent(&self, target: &Path, total: u64, validator: &Option<String>) -> bool {
        let part_len = std::fs::metadata(part_path(target)).map(|m| m.len()).ok();
        if self.total != total || self.validator != *validator || part_len != Some(total) {
            return false;
        }
        // The segments must tile the file exactly.
        let mut segments: Vec<&Segment> = self.segments.iter().collect();
        segments.sort_by_key(|s| s.start);
        let mut next = 0;
        for segment in segments {
            if segment.start != next || segment.end < segment.start || segment.done > segment.len()
            {
                return false;
            }
            next = segment.end + 1;
        }
        next == total
    }

    /// Written to a temporary file first so a crash never leaves half a state.
    pub(crate) async fn save(&self, target: &Path) -> Result<()> {
        let path = state_path(target);
        let tmp = with_suffix(&path, ".tmp");
        let json = serde_json::to_vec(self).expect("state is always serialisable");
        fs::write(&tmp, json).await?;
        fs::rename(&tmp, &path).await?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Segmented download

/// Everything the segment workers of one download share.
struct Shared {
    client: Client,
    opts: DownloadOptions,
    validator: Option<String>,
    part: PathBuf,
    segments: Mutex<Vec<Segment>>,
    progress: Arc<Progress>,
    /// Cancelling this halts the workers without touching the caller's token.
    stop: CancellationToken,
}

impl Shared {
    /// Cuts the segment with the most work left in two and returns the index
    /// of the new half, so a connection that just finished stays useful.
    fn split_largest(&self) -> Option<usize> {
        let mut segments = self.segments.lock().unwrap();
        let (index, unclaimed) = segments
            .iter()
            .enumerate()
            .map(|(i, s)| (i, s.unclaimed()))
            .max_by_key(|&(_, unclaimed)| unclaimed)?;
        if unclaimed < 2 * MIN_SEGMENT {
            return None;
        }
        let old = &mut segments[index];
        let mid = old.start + old.claimed + unclaimed / 2;
        let new = Segment {
            start: mid,
            end: old.end,
            done: 0,
            claimed: 0,
        };
        old.end = mid - 1;
        segments.push(new);
        Some(segments.len() - 1)
    }
}

async fn segmented(
    client: &Client,
    opts: &DownloadOptions,
    target: &Path,
    mut state: State,
    progress: &Arc<Progress>,
    cancel: &CancellationToken,
) -> Result<()> {
    let part = part_path(target);
    let file = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(&part)
        .await?;
    file.set_len(state.total).await?;
    drop(file);

    let already: u64 = state.segments.iter().map(|s| s.done).sum();
    progress.downloaded.store(already, Ordering::Relaxed);
    state.save(target).await?;

    let shared = Arc::new(Shared {
        client: client.clone(),
        opts: opts.clone(),
        validator: state.validator.clone(),
        part: part.clone(),
        segments: Mutex::new(state.segments.clone()),
        progress: progress.clone(),
        stop: cancel.child_token(),
    });

    // A resumed download may hold more unfinished segments than connections.
    let mut pending: VecDeque<usize> = (0..state.segments.len())
        .filter(|&i| !state.segments[i].is_finished())
        .collect();
    let mut workers = JoinSet::new();
    for _ in 0..opts.connections.clamp(1, MAX_CONNECTIONS) {
        if let Some(index) = pending.pop_front() {
            workers.spawn(run_segment(shared.clone(), index));
        }
    }

    let mut tick = tokio::time::interval(STATE_SAVE_INTERVAL);
    let outcome = loop {
        tokio::select! {
            _ = tick.tick() => {
                state.segments = shared.segments.lock().unwrap().clone();
                state.save(target).await?;
            }
            joined = workers.join_next() => match joined {
                None => break Ok(()),
                Some(Ok(Ok(()))) => {
                    if let Some(index) = pending.pop_front().or_else(|| shared.split_largest()) {
                        workers.spawn(run_segment(shared.clone(), index));
                    }
                }
                Some(Ok(Err(e))) => break Err(e),
                Some(Err(e)) => break Err(Error::Task(e)),
            },
        }
    };

    if let Err(error) = outcome {
        shared.stop.cancel();
        while workers.join_next().await.is_some() {}
        state.segments = shared.segments.lock().unwrap().clone();
        state.save(target).await?;
        return Err(error);
    }

    fs::rename(&part, target).await?;
    let _ = fs::remove_file(state_path(target)).await;
    Ok(())
}

/// Downloads one segment, retrying with backoff until it is complete.
async fn run_segment(shared: Arc<Shared>, index: usize) -> Result<()> {
    let done = || shared.segments.lock().unwrap()[index].done;
    let mut file = OpenOptions::new().write(true).open(&shared.part).await?;
    let mut failures = 0u32;
    loop {
        let before = done();
        let error = match fetch_segment(&shared, index, &mut file).await {
            Ok(()) => return Ok(()),
            Err(e) if !is_retryable(&e) => return Err(e),
            Err(e) => e,
        };
        // Progress since the last attempt means the link works: start counting again.
        failures = if done() > before { 1 } else { failures + 1 };
        if failures > shared.opts.max_retries {
            return Err(error);
        }
        tokio::select! {
            _ = shared.stop.cancelled() => return Err(Error::Cancelled),
            _ = tokio::time::sleep(backoff(failures)) => {}
        }
    }
}

/// One HTTP request covering whatever is left of the segment.
async fn fetch_segment(shared: &Shared, index: usize, file: &mut fs::File) -> Result<()> {
    let (pos, end) = {
        let mut segments = shared.segments.lock().unwrap();
        let segment = &mut segments[index];
        segment.claimed = segment.done;
        (segment.start + segment.done, segment.end)
    };
    if pos > end {
        return Ok(());
    }
    let mut request = shared
        .opts
        .get(&shared.client)
        .header(RANGE, format!("bytes={pos}-{end}"));
    if let Some(validator) = &shared.validator {
        request = request.header(IF_RANGE, validator);
    }
    let mut resp = tokio::select! {
        _ = shared.stop.cancelled() => return Err(Error::Cancelled),
        r = request.send() => r?,
    };
    match resp.status() {
        StatusCode::PARTIAL_CONTENT => {}
        // A full-body answer would be written at the wrong offset.
        StatusCode::OK => return Err(Error::RemoteChanged),
        s => return Err(Error::Status(s)),
    }

    file.seek(SeekFrom::Start(pos)).await?;
    loop {
        let chunk = tokio::select! {
            _ = shared.stop.cancelled() => return Err(Error::Cancelled),
            c = resp.chunk() => c?,
        };
        let Some(chunk) = chunk else {
            return Err(Error::Truncated);
        };
        // The segment may have been split since the request was sent, so the
        // end is re-read; claiming first keeps a concurrent split beyond us.
        let n = {
            let mut segments = shared.segments.lock().unwrap();
            let segment = &mut segments[index];
            let n = (chunk.len() as u64).min(segment.unclaimed());
            segment.claimed += n;
            n
        };
        file.write_all(&chunk[..n as usize]).await?;
        // tokio writes in the background; only count bytes that reached the OS.
        file.flush().await?;
        shared.progress.downloaded.fetch_add(n, Ordering::Relaxed);
        let finished = {
            let mut segments = shared.segments.lock().unwrap();
            let segment = &mut segments[index];
            segment.done += n;
            segment.is_finished()
        };
        if finished {
            return Ok(());
        }
        if let Some(limiter) = &shared.opts.limiter {
            tokio::select! {
                _ = shared.stop.cancelled() => return Err(Error::Cancelled),
                _ = limiter.acquire(n) => {}
            }
        }
    }
}

/// 1 s, 2 s, 4 s, ... capped at 30 s.
pub(crate) fn backoff(failures: u32) -> Duration {
    Duration::from_millis(500 << failures.min(6)).min(MAX_BACKOFF)
}

pub(crate) fn is_retryable(error: &Error) -> bool {
    match error {
        Error::Http(_) | Error::Truncated => true,
        Error::Status(s) => {
            s.is_server_error()
                || *s == StatusCode::TOO_MANY_REQUESTS
                || *s == StatusCode::REQUEST_TIMEOUT
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Fallback for servers without range support: one stream, no resume.

async fn single_stream(
    client: &Client,
    opts: &DownloadOptions,
    target: &Path,
    total: Option<u64>,
    progress: &Progress,
    cancel: &CancellationToken,
) -> Result<()> {
    let part = part_path(target);
    let _ = fs::remove_file(state_path(target)).await;
    let mut resp = tokio::select! {
        _ = cancel.cancelled() => return Err(Error::Cancelled),
        r = opts.get(client).send() => r?,
    };
    if !resp.status().is_success() {
        return Err(Error::Status(resp.status()));
    }
    let mut file = fs::File::create(&part).await?;
    let mut written = 0u64;
    let outcome: Result<()> = async {
        loop {
            let chunk = tokio::select! {
                _ = cancel.cancelled() => return Err(Error::Cancelled),
                c = resp.chunk() => c?,
            };
            let Some(chunk) = chunk else { break };
            file.write_all(&chunk).await?;
            written += chunk.len() as u64;
            progress.downloaded.store(written, Ordering::Relaxed);
            if let Some(limiter) = &opts.limiter {
                tokio::select! {
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    _ = limiter.acquire(chunk.len() as u64) => {}
                }
            }
        }
        file.flush().await?;
        match total {
            Some(total) if written != total => Err(Error::Truncated),
            _ => Ok(()),
        }
    }
    .await;
    drop(file);
    if let Err(error) = outcome {
        // Nothing to resume from, so do not leave a useless partial file.
        let _ = fs::remove_file(&part).await;
        return Err(error);
    }
    fs::rename(&part, target).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Integrity

async fn verify_sha256(path: &Path, expected: &str) -> Result<()> {
    let path = path.to_owned();
    let actual = tokio::task::spawn_blocking(move || -> std::io::Result<String> {
        use sha2::Digest;
        use std::fmt::Write;
        let mut file = std::fs::File::open(path)?;
        let mut hasher = sha2::Sha256::new();
        let mut buffer = vec![0u8; 1024 * 1024];
        loop {
            let n = std::io::Read::read(&mut file, &mut buffer)?;
            if n == 0 {
                break;
            }
            hasher.update(&buffer[..n]);
        }
        let mut hex = String::new();
        for byte in hasher.finalize().iter() {
            write!(hex, "{byte:02x}").expect("writing to a String cannot fail");
        }
        Ok(hex)
    })
    .await??;
    let expected = expected.trim().to_ascii_lowercase();
    if actual == expected {
        Ok(())
    } else {
        Err(Error::Checksum { expected, actual })
    }
}
