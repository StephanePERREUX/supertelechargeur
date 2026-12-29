use std::collections::{BTreeSet, VecDeque};
use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
use crate::sources::{SourceInfo, SourceState, Sources};
use crate::{dash, ftp, hls, mirror, torrent, youtube};

const MAX_CONNECTIONS: usize = 32;
/// Below this size an extra connection costs more than it saves.
const MIN_SEGMENT: u64 = 1024 * 1024;
const STATE_SAVE_INTERVAL: Duration = Duration::from_secs(1);
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// Below this size it is not worth asking the server for its mirrors.
const MIN_MIRRORED: u64 = 4 * MIN_SEGMENT;
/// Mirrors used at once, and how many are tried to get there.
const MAX_MIRRORS: usize = 5;
const MAX_MIRRORS_TRIED: usize = 12;
/// How often a connection looks at its speed, and at the other sources.
const SPEED_WINDOW: Duration = Duration::from_millis(500);
/// Too little to tell a speed from.
const MIN_MEASURED: u64 = 128 * 1024;
/// Silence after which a source is left, when there is another.
const STALLED: Duration = Duration::from_secs(10);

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
    #[error("yt-dlp is needed for YouTube videos, and it is not installed")]
    YtDlpMissing,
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
    #[error("cannot use another source: {0}")]
    Mirror(String),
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
    /// Other addresses of the same file, used along with `url` once their
    /// size and extracts of their content have been compared with it.
    pub mirrors: Vec<String>,
    /// Also use the mirrors the server announces.
    pub announced_mirrors: bool,
    /// The name an earlier attempt gave the file, to find it again when the
    /// server is no longer there to say it.
    pub known_name: Option<String>,
    /// Shared bandwidth cap; share one limiter between downloads for a global cap.
    pub limiter: Option<Arc<RateLimiter>>,
    /// Proxy for the programs called on for a download, which do not go
    /// through the client; empty to follow the system's settings.
    pub proxy: String,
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
            mirrors: Vec::new(),
            announced_mirrors: true,
            known_name: None,
            limiter: None,
            proxy: String::new(),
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

    /// A request to one of the sources; only the original address gets this
    /// download's extra headers.
    fn get_source(&self, client: &Client, url: &str, origin: bool) -> RequestBuilder {
        match origin {
            true => self.get_url(client, url),
            false => mirror::request(client, self, url),
        }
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
    sources: Mutex<Option<Arc<Sources>>>,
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

    /// Where the file is coming from: its address and the mirrors tried.
    /// Empty until the transfer has started, and for anything but a web file
    /// fetched in segments.
    pub fn sources(&self) -> Vec<SourceInfo> {
        let sources = self.sources.lock().unwrap();
        sources.as_ref().map(|s| s.list()).unwrap_or_default()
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
    if youtube::is_video_page(&opts.url) {
        let target = youtube::download(opts, &progress, &cancel).await?;
        return verified(target, opts).await;
    }
    match web_download(client, opts, &progress, &cancel).await {
        // Some mirror gave wrong data. Without the mirrors it can only be
        // the server's own.
        Err(Failure::Mirrored(_)) => {
            let mut alone = opts.clone();
            alone.mirrors.clear();
            alone.announced_mirrors = false;
            progress.set_downloaded(0);
            web_download(client, &alone, &progress, &cancel).await
        }
        outcome => outcome,
    }
    .map_err(|failure| match failure {
        Failure::Plain(error) | Failure::Mirrored(error) => error,
    })
}

enum Failure {
    Plain(Error),
    /// The checksum is wrong, some of the data came from mirrors, and the
    /// server can still be asked for all of it. The file has been deleted.
    Mirrored(Error),
}

impl<E: Into<Error>> From<E> for Failure {
    fn from(error: E) -> Self {
        Failure::Plain(error.into())
    }
}

async fn web_download(
    client: &Client,
    opts: &DownloadOptions,
    progress: &Arc<Progress>,
    cancel: &CancellationToken,
) -> std::result::Result<PathBuf, Failure> {
    // A busy server (429, 5xx) or a network hiccup is worth waiting out here
    // too, not only once the transfer has started. Less so with mirrors.
    let patience = match opts.mirrors.is_empty() {
        true => opts.max_retries,
        false => opts.max_retries.min(2),
    };
    let mut failures = 0u32;
    let probe = loop {
        match probe(client, opts, cancel).await {
            Ok(probe) => break probe,
            Err(e) if is_retryable(&e) && failures < patience => failures += 1,
            Err(Error::Cancelled) => return Err(Error::Cancelled.into()),
            Err(e) if opts.mirrors.is_empty() => return Err(e.into()),
            Err(e) => return Ok(from_mirrors(client, opts, e, progress, cancel).await?),
        }
        tokio::select! {
            _ = cancel.cancelled() => return Err(Error::Cancelled.into()),
            _ = tokio::time::sleep(backoff(failures)) => {}
        }
    };
    let content_type = probe.content_type.as_deref();
    if hls::is_playlist(&opts.url, content_type) {
        let target = hls::download(client, opts, progress, cancel).await?;
        return Ok(verified(target, opts).await?);
    }
    if torrent::is_torrent_file(&opts.url, content_type) {
        let description = opts.get_url(client, &opts.url).send().await?;
        let bytes = description.error_for_status()?.bytes().await?.to_vec();
        let source = torrent::Source::File(bytes);
        return Ok(torrent::download(source, opts, progress, cancel).await?);
    }
    if dash::is_manifest(&opts.url, content_type) {
        let target = dash::download(client, opts, progress, cancel).await?;
        return Ok(verified(target, opts).await?);
    }
    if mirror::is_metalink(&opts.url, content_type) {
        let described = described_by_metalink(client, opts).await?;
        // Its first mirror stands for the original address.
        return Box::pin(web_download(client, &described, progress, cancel)).await;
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
            let sources = Arc::new(Sources::default());
            sources.add(&opts.url, state.validator.clone(), true);
            let announced = (opts.announced_mirrors && total >= MIN_MIRRORED)
                .then_some((probe.announced, probe.redirected));
            let origin = Origin { sources, announced };
            let checks = segmented(client, opts, &target, state, origin, progress, cancel).await?;
            return match checks.verify(&target, opts).await {
                Err(error @ Error::Checksum { .. }) if checks.mirrored => {
                    fs::remove_file(&target).await?;
                    Err(Failure::Mirrored(error))
                }
                Err(error) => Err(error.into()),
                Ok(()) => Ok(target),
            };
        }
        None => single_stream(client, opts, &target, probe.total, progress, cancel).await?,
    }

    Ok(verified(target, opts).await?)
}

/// The download a Metalink document stands for.
async fn described_by_metalink(client: &Client, opts: &DownloadOptions) -> Result<DownloadOptions> {
    let files = mirror::fetch_metalink(opts.get(client)).await?;
    let mut files = files.unwrap_or_default();
    if files.len() != 1 {
        let reason = format!("this Metalink describes {} files, not one", files.len());
        return Err(Error::Mirror(reason));
    }
    let file = files.remove(0);
    let mut mirrors = file.mirrors.into_iter();
    let first = mirrors.find(|url| !mirror::is_metalink(url, None));
    let mut described = opts.clone();
    described.url = first.ok_or_else(|| Error::Mirror("it gives no web address".into()))?;
    described.mirrors.extend(mirrors);
    // Meant for the site of the document, not for the mirrors.
    described
        .headers
        .retain(|(name, _)| name.eq_ignore_ascii_case("user-agent"));
    described.file_name = described.file_name.or(Some(file.name));
    described.sha256 = described.sha256.or(file.sha256);
    Ok(described)
}

/// Downloads, or finishes downloading, from the mirrors alone: the server
/// failed with `error`.
async fn from_mirrors(
    client: &Client,
    opts: &DownloadOptions,
    error: Error,
    progress: &Arc<Progress>,
    cancel: &CancellationToken,
) -> Result<PathBuf> {
    let from_url = || {
        let url = reqwest::Url::parse(&opts.url).ok()?;
        filename::from_url(&url)
    };
    let name = opts.file_name.clone().or_else(|| opts.known_name.clone());
    let name = filename::sanitize(&name.or_else(from_url).unwrap_or_default());
    fs::create_dir_all(&opts.dir).await?;
    let (target, _claim, _) = choose_target(&opts.dir.join(name), &opts.url, None, &None);
    let mut saved = State::read(&target)
        .filter(|state| state.is_coherent(&target, state.total, &state.validator));
    let samples = match &saved {
        Some(state) => mirror::local_samples(&part_path(&target), &state.written())?,
        None => Vec::new(),
    };

    let sources = Arc::new(Sources::default());
    sources.reject(&opts.url, true, SourceState::Failed);
    for url in &opts.mirrors {
        let request = mirror::request(client, opts, url);
        let probe = match probe_with(request, cancel).await {
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Ok(probe) if probe.ranged => probe,
            _ => {
                sources.reject(url, false, SourceState::Failed);
                continue;
            }
        };
        let Some(total) = probe.total.filter(|&total| total > 0) else {
            continue;
        };
        // What is already on disk must be the start of this very file.
        if let Some(state) = &saved
            && (state.total != total
                || !mirror::matches(client, opts, url, total, &samples)
                    .await
                    .unwrap_or(false))
        {
            sources.reject(url, false, SourceState::Different);
            continue;
        }
        sources.add(url, probe.validator, false);
        progress.set_total(total);
        progress.set_path(&target);
        let state = saved
            .take()
            .unwrap_or_else(|| State::fresh(&opts.url, total, None, opts.connections));
        let origin = Origin {
            sources,
            announced: None,
        };
        let checks = segmented(client, opts, &target, state, origin, progress, cancel).await?;
        checks.verify(&target, opts).await?;
        return Ok(target);
    }
    *progress.sources.lock().unwrap() = Some(sources);
    Err(error)
}

/// What an unfinished download has on disk, to compare copies with: the size
/// of the file and extracts of it.
pub(crate) fn partial_samples(target: &Path, url: &str) -> Option<(u64, mirror::Samples)> {
    let state = State::read(target).filter(|state| state.url == url)?;
    let samples = mirror::local_samples(&part_path(target), &state.written()).ok()?;
    Some((state.total, samples))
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

pub(crate) struct Probe {
    pub total: Option<u64>,
    pub ranged: bool,
    /// Strong ETag or Last-Modified, sent back as `If-Range`.
    validator: Option<String>,
    pub name: String,
    content_type: Option<String>,
    announced: mirror::Announced,
    /// The answer came from another address than the one asked.
    redirected: bool,
    url: reqwest::Url,
}

/// Asks for the first byte only: a 206 answer proves range support and gives
/// the total size, which a HEAD request often does not.
pub(crate) async fn probe(
    client: &Client,
    opts: &DownloadOptions,
    cancel: &CancellationToken,
) -> Result<Probe> {
    let mut probe = probe_with(opts.get(client), cancel).await?;
    let asked = reqwest::Url::parse(&opts.url).ok();
    probe.redirected = asked.is_some_and(|asked| asked != probe.url);
    Ok(probe)
}

async fn probe_with(request: RequestBuilder, cancel: &CancellationToken) -> Result<Probe> {
    let request = request.header(RANGE, "bytes=0-0").send();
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
        announced: mirror::announced(resp.headers(), resp.url()),
        redirected: false,
        url: resp.url().clone(),
    })
}

/// Parses the total out of `Content-Range: bytes 0-0/12345`.
pub(crate) fn content_range_total(resp: &Response) -> Option<u64> {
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
    /// Some of the data came from a mirror.
    #[serde(default)]
    mirrored: bool,
    /// The checksum the server or its Metalink announced.
    #[serde(default)]
    sha256: Option<String>,
}

impl State {
    /// The ranges safely on disk, as start and length.
    fn written(&self) -> Vec<(u64, u64)> {
        self.segments.iter().map(|s| (s.start, s.done)).collect()
    }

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
            mirrored: false,
            sha256: None,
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
            mirrored: false,
            sha256: None,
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
    total: u64,
    sources: Arc<Sources>,
    /// The checksum announced along with the mirrors.
    announced_sha256: Mutex<Option<String>>,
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

/// Where a segmented download starts from.
struct Origin {
    sources: Arc<Sources>,
    /// What the server announced and whether it redirected the request;
    /// `None` to use only the mirrors given.
    announced: Option<(mirror::Announced, bool)>,
}

/// How to check a file once its last segment is there.
struct Checks {
    mirrored: bool,
    /// The announced checksum, which only matters once mirrors took part.
    sha256: Option<String>,
}

impl Checks {
    async fn verify(&self, target: &Path, opts: &DownloadOptions) -> Result<()> {
        let announced = self.sha256.as_ref().filter(|_| self.mirrored);
        match opts.sha256.as_ref().or(announced) {
            Some(expected) => verify_sha256(target, expected).await,
            None => Ok(()),
        }
    }
}

/// Looks for mirrors and hands over those that hold the same file, while the
/// download is already running from the sources it has.
async fn scout(shared: Arc<Shared>, announced: Option<(mirror::Announced, bool)>) {
    let (client, opts) = (&shared.client, &shared.opts);
    let mut candidates: Vec<String> = opts.mirrors.clone();
    if let Some((mut announced, redirected)) = announced {
        let asked = match announced.metalinks.first() {
            Some(url) => Some(opts.get_source(client, url, same_site(url, &opts.url))),
            // Servers that spread people over mirrors describe them on request.
            None if redirected && announced.mirrors.is_empty() => Some(opts.get(client)),
            None => None,
        };
        if let Some(request) = asked
            && let Ok(Some(files)) = mirror::fetch_metalink(request).await
            && let Some(file) = files.into_iter().find(|f| f.size == Some(shared.total))
        {
            announced.mirrors.extend(file.mirrors);
            announced.sha256 = file.sha256.or(announced.sha256);
        }
        // A plain connection can be tampered with; a checksum would tell.
        let safe = |url: &String| {
            url.starts_with("https:")
                || opts.url.starts_with("http:")
                || opts.sha256.is_some()
                || announced.sha256.is_some()
        };
        candidates.extend(announced.mirrors.iter().filter(|url| safe(url)).cloned());
        if announced.sha256.is_some() {
            *shared.announced_sha256.lock().unwrap() = announced.sha256;
        }
    }
    let known: Vec<String> = shared.sources.list().into_iter().map(|s| s.url).collect();
    let mut seen = BTreeSet::from_iter(known);
    candidates.retain(|url| mirror::is_web(url) && seen.insert(url.clone()));
    if candidates.is_empty() {
        return;
    }

    // A source that is already trusted says what the file looks like.
    let sources = shared.sources.list();
    let Some(trusted) = sources.iter().find(|s| s.state == SourceState::Usable) else {
        return;
    };
    let request = || opts.get_source(client, &trusted.url, trusted.origin);
    let Ok(samples) = mirror::reference(request, shared.total).await else {
        return;
    };
    let mut used = 0;
    for url in candidates.into_iter().take(MAX_MIRRORS_TRIED) {
        if used == MAX_MIRRORS {
            return;
        }
        let request = mirror::request(client, opts, &url);
        let Ok(probe) = probe_with(request, &shared.stop).await else {
            shared.sources.reject(&url, false, SourceState::Failed);
            continue;
        };
        if !probe.ranged {
            shared.sources.reject(&url, false, SourceState::Failed);
            continue;
        }
        match mirror::matches(client, opts, &url, shared.total, &samples).await {
            Ok(true) => {
                shared.sources.add(&url, probe.validator, false);
                used += 1;
            }
            Ok(false) => shared.sources.reject(&url, false, SourceState::Different),
            Err(_) => shared.sources.reject(&url, false, SourceState::Failed),
        }
    }
}

fn same_site(a: &str, b: &str) -> bool {
    match (reqwest::Url::parse(a), reqwest::Url::parse(b)) {
        (Ok(a), Ok(b)) => a.origin() == b.origin(),
        _ => false,
    }
}

async fn segmented(
    client: &Client,
    opts: &DownloadOptions,
    target: &Path,
    mut state: State,
    origin: Origin,
    progress: &Arc<Progress>,
    cancel: &CancellationToken,
) -> Result<Checks> {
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
        total: state.total,
        sources: origin.sources,
        announced_sha256: Mutex::new(state.sha256.clone()),
        part: part.clone(),
        segments: Mutex::new(state.segments.clone()),
        progress: progress.clone(),
        stop: cancel.child_token(),
    });

    *progress.sources.lock().unwrap() = Some(shared.sources.clone());
    let mirrored_before = state.mirrored;
    let refresh = |state: &mut State| {
        state.segments = shared.segments.lock().unwrap().clone();
        state.mirrored = mirrored_before || shared.sources.mirrored();
        state.sha256 = shared.announced_sha256.lock().unwrap().clone();
    };
    // Dropping it, on every way out, ends the search for mirrors.
    let mut scouts = JoinSet::new();
    if origin.announced.is_some() || !opts.mirrors.is_empty() {
        scouts.spawn(scout(shared.clone(), origin.announced));
    }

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
                refresh(&mut state);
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
        refresh(&mut state);
        state.save(target).await?;
        return Err(error);
    }

    fs::rename(&part, target).await?;
    let _ = fs::remove_file(state_path(target)).await;
    refresh(&mut state);
    Ok(Checks {
        mirrored: state.mirrored,
        sha256: state.sha256,
    })
}

/// Downloads one segment, retrying with backoff until it is complete. With
/// several sources, a failure moves on to another one rather than waiting.
async fn run_segment(shared: Arc<Shared>, index: usize) -> Result<()> {
    let done = || shared.segments.lock().unwrap()[index].done;
    let mut file = OpenOptions::new().write(true).open(&shared.part).await?;
    let mut failures = 0u32;
    let mut source = shared.sources.pick();
    loop {
        let before = done();
        let outcome = fetch_segment(&shared, index, source, &mut file).await;
        shared.sources.release(source);
        let error = match outcome {
            Ok(Fetched::Finished) => return Ok(()),
            Ok(Fetched::MoveTo(better)) => {
                source = better;
                continue;
            }
            Err(e @ (Error::Cancelled | Error::Io(_))) => return Err(e),
            // The mirrors hold what the original address no longer does.
            Err(Error::RemoteChanged) if shared.sources.get(source).2 => {
                return Err(Error::RemoteChanged);
            }
            Err(e) => e,
        };
        let another = shared.sources.failed(source, !is_retryable(&error));
        if !shared.sources.any_alive() {
            return Err(error);
        }
        if !another {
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
        source = shared.sources.pick();
    }
}

enum Fetched {
    Finished,
    /// This source, where the connection is already counted, is worth
    /// carrying on with.
    MoveTo(usize),
}

/// One HTTP request covering whatever is left of the segment.
async fn fetch_segment(
    shared: &Shared,
    index: usize,
    source: usize,
    file: &mut fs::File,
) -> Result<Fetched> {
    let (pos, end) = {
        let mut segments = shared.segments.lock().unwrap();
        let segment = &mut segments[index];
        segment.claimed = segment.done;
        (segment.start + segment.done, segment.end)
    };
    if pos > end {
        return Ok(Fetched::Finished);
    }
    let (url, validator, origin) = shared.sources.get(source);
    let mut request = shared
        .opts
        .get_source(&shared.client, &url, origin)
        .header(RANGE, format!("bytes={pos}-{end}"));
    if let Some(validator) = validator {
        request = request.header(IF_RANGE, validator);
    }
    // Only worth giving up on a silent source when there is another.
    let stalled = || async {
        loop {
            tokio::time::sleep(STALLED).await;
            if shared.sources.has_choice() {
                return;
            }
        }
    };
    let mut resp = tokio::select! {
        _ = shared.stop.cancelled() => return Err(Error::Cancelled),
        _ = stalled() => return Err(Error::Truncated),
        r = request.send() => r?,
    };
    match resp.status() {
        StatusCode::PARTIAL_CONTENT => {}
        // A full-body answer would be written at the wrong offset.
        StatusCode::OK => return Err(Error::RemoteChanged),
        s => return Err(Error::Status(s)),
    }
    if content_range_total(&resp).is_some_and(|total| total != shared.total) {
        return Err(Error::RemoteChanged);
    }

    let mut window = (Instant::now(), 0u64);
    file.seek(SeekFrom::Start(pos)).await?;
    loop {
        let chunk = tokio::select! {
            _ = shared.stop.cancelled() => return Err(Error::Cancelled),
            _ = stalled() => return Err(Error::Truncated),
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
        shared.sources.received(source, n);
        let left = {
            let mut segments = shared.segments.lock().unwrap();
            let segment = &mut segments[index];
            segment.done += n;
            segment.len().saturating_sub(segment.done)
        };
        window.1 += n;
        if left == 0 {
            // A fast source is done before its speed is ever looked at.
            if window.1 >= MIN_MEASURED {
                let elapsed = window.0.elapsed().as_secs_f64().max(0.001);
                let speed = window.1 as f64 / elapsed;
                shared.sources.measured(source, speed, false);
            }
            return Ok(Fetched::Finished);
        }
        if let Some(limiter) = &shared.opts.limiter {
            tokio::select! {
                _ = shared.stop.cancelled() => return Err(Error::Cancelled),
                _ = limiter.acquire(n) => {}
            }
        }
        let elapsed = window.0.elapsed();
        if elapsed >= SPEED_WINDOW {
            let speed = window.1 as f64 / elapsed.as_secs_f64();
            window = (Instant::now(), 0);
            // Not worth a new connection for what a second will finish.
            let may_move = left as f64 > speed;
            if let Some(better) = shared.sources.measured(source, speed, may_move) {
                return Ok(Fetched::MoveTo(better));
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
