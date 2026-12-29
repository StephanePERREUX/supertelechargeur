//! HLS video: a playlist (`.m3u8`) listing many small segments. They are
//! fetched in parallel, decrypted when AES-128 protected, and joined into a
//! single file. Finished segments are kept on disk, so an interrupted download
//! resumes with the missing ones only.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use reqwest::{Client, Url};
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::engine::{self, DownloadOptions, Error, Progress, Result, State};
use crate::ffmpeg;
use crate::filename;
use crate::tool::Tool;

/// Segments are small; more connections than this only annoys the server.
const MAX_CONNECTIONS: usize = 16;

pub(crate) fn is_playlist(url: &str, content_type: Option<&str>) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.to_ascii_lowercase().ends_with(".m3u8")
        || content_type.is_some_and(|t| t.to_ascii_lowercase().contains("mpegurl"))
}

/// Where the segments of the unfinished download of `target` are kept.
pub(crate) fn parts_dir(target: &Path) -> PathBuf {
    engine::with_suffix(target, ".parts")
}

fn unsupported(reason: impl Into<String>) -> Error {
    Error::Stream(reason.into())
}

// ---------------------------------------------------------------------------
// Playlists

/// The value of `name` in a tag's attribute list (`A=1,B="x,y",C=0x1F`).
fn attribute<'a>(attributes: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = attributes;
    while !rest.is_empty() {
        let (key, after) = rest.split_once('=')?;
        let (value, next) = match after.strip_prefix('"') {
            Some(quoted) => {
                let (value, tail) = quoted.split_once('"')?;
                (value, tail.strip_prefix(',').unwrap_or(tail))
            }
            None => after.split_once(',').unwrap_or((after, "")),
        };
        if key.trim().eq_ignore_ascii_case(name) {
            return Some(value);
        }
        rest = next;
    }
    None
}

fn join(base: &Url, reference: &str) -> Result<Url> {
    base.join(reference.trim())
        .map_err(|e| unsupported(format!("bad address in the playlist: {e}")))
}

#[derive(Debug, PartialEq)]
struct Variant {
    video: Url,
    /// The playlist of the sound track, when it is not part of the picture's.
    audio: Option<Url>,
}

/// Picks the best variant of a master playlist; `None` if `text` is already a
/// media playlist.
fn best_variant(base: &Url, text: &str) -> Result<Option<Variant>> {
    let lines = || text.lines().map(str::trim);
    let mut best: Option<(u64, Url, Option<&str>)> = None;
    let mut pending: Option<(u64, Option<&str>)> = None;
    for line in lines() {
        if let Some(attributes) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            let bandwidth = attribute(attributes, "BANDWIDTH")
                .and_then(|b| b.parse().ok())
                .unwrap_or(0);
            pending = Some((bandwidth, attribute(attributes, "AUDIO")));
        } else if !line.is_empty()
            && !line.starts_with('#')
            && let Some((bandwidth, group)) = pending.take()
            && best.as_ref().is_none_or(|(b, ..)| bandwidth > *b)
        {
            best = Some((bandwidth, join(base, line)?, group));
        }
    }
    let Some((_, video, group)) = best else {
        return Ok(None);
    };

    // The variant's audio group, if it has its own playlists: the default
    // rendition, else the first one.
    let mut audio = None;
    for line in lines() {
        if let Some(attributes) = line.strip_prefix("#EXT-X-MEDIA:")
            && attribute(attributes, "TYPE") == Some("AUDIO")
            && group.is_some()
            && attribute(attributes, "GROUP-ID") == group
            && let Some(uri) = attribute(attributes, "URI")
        {
            let url = join(base, uri)?;
            if attribute(attributes, "DEFAULT") == Some("YES") {
                audio = Some(url);
                break;
            }
            audio.get_or_insert(url);
        }
    }
    Ok(Some(Variant { video, audio }))
}

#[derive(Debug, Clone, PartialEq)]
struct Key {
    url: Url,
    iv: [u8; 16],
}

#[derive(Debug, Clone, PartialEq)]
struct Segment {
    url: Url,
    key: Option<Key>,
}

#[derive(Debug, Default, PartialEq)]
struct Media {
    /// The initialisation segment of fragmented MP4 streams.
    init: Option<Url>,
    segments: Vec<Segment>,
}

fn parse_iv(text: &str) -> Option<[u8; 16]> {
    let hex = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))?;
    u128::from_str_radix(hex, 16).ok().map(u128::to_be_bytes)
}

fn parse_media(base: &Url, text: &str) -> Result<Media> {
    let mut media = Media::default();
    let mut sequence: u128 = 0;
    let mut key: Option<(Url, Option<[u8; 16]>)> = None;
    let mut ended = false;
    for line in text.lines().map(str::trim) {
        if let Some(number) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            sequence = number.trim().parse().unwrap_or(0);
        } else if let Some(attributes) = line.strip_prefix("#EXT-X-KEY:") {
            key = match attribute(attributes, "METHOD") {
                Some("NONE") | None => None,
                Some("AES-128") => {
                    let uri = attribute(attributes, "URI")
                        .ok_or_else(|| unsupported("its encryption key has no address"))?;
                    let iv = attribute(attributes, "IV").and_then(parse_iv);
                    Some((join(base, uri)?, iv))
                }
                Some(method) => {
                    return Err(unsupported(format!(
                        "it is protected with {method}, which is not supported"
                    )));
                }
            };
        } else if let Some(attributes) = line.strip_prefix("#EXT-X-MAP:") {
            if attribute(attributes, "BYTERANGE").is_some() {
                return Err(unsupported("byte-range segments are not supported"));
            }
            let uri = attribute(attributes, "URI")
                .ok_or_else(|| unsupported("its header segment has no address"))?;
            media.init = Some(join(base, uri)?);
        } else if line.starts_with("#EXT-X-BYTERANGE") {
            return Err(unsupported("byte-range segments are not supported"));
        } else if line.starts_with("#EXT-X-ENDLIST") {
            ended = true;
        } else if !line.is_empty() && !line.starts_with('#') {
            // Without an explicit IV, the segment's sequence number is the IV.
            let key = key.as_ref().map(|(url, iv)| Key {
                url: url.clone(),
                iv: iv.unwrap_or(sequence.to_be_bytes()),
            });
            media.segments.push(Segment {
                url: join(base, line)?,
                key,
            });
            sequence += 1;
        }
    }
    if media.segments.is_empty() {
        return Err(unsupported("the playlist lists no segment"));
    }
    if !ended {
        return Err(unsupported("it is a live broadcast"));
    }
    Ok(media)
}

fn decrypt(key: &[u8; 16], iv: &[u8; 16], mut data: Vec<u8>) -> Result<Vec<u8>> {
    use cbc::cipher::{BlockModeDecrypt, KeyIvInit, block_padding::Pkcs7};
    let length = cbc::Decryptor::<aes::Aes128>::new(key.into(), iv.into())
        .decrypt_padded::<Pkcs7>(&mut data)
        .map_err(|_| unsupported("a segment could not be decrypted"))?
        .len();
    data.truncate(length);
    Ok(data)
}

// ---------------------------------------------------------------------------
// Fetching

pub(crate) struct Fetcher {
    client: Client,
    opts: DownloadOptions,
    stop: CancellationToken,
}

impl Fetcher {
    pub(crate) fn new(client: &Client, opts: &DownloadOptions, cancel: &CancellationToken) -> Self {
        Self {
            client: client.clone(),
            opts: opts.clone(),
            stop: cancel.child_token(),
        }
    }

    async fn text(&self, url: &Url) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.get(url).await?).into_owned())
    }

    /// The whole body of `url`, retried like any other request.
    pub(crate) async fn get(&self, url: &Url) -> Result<Vec<u8>> {
        let mut failures = 0u32;
        loop {
            match self.get_once(url).await {
                Ok(body) => return Ok(body),
                Err(e) if engine::is_retryable(&e) && failures < self.opts.max_retries => {
                    failures += 1;
                }
                Err(e) => return Err(e),
            }
            tokio::select! {
                _ = self.stop.cancelled() => return Err(Error::Cancelled),
                _ = tokio::time::sleep(engine::backoff(failures)) => {}
            }
        }
    }

    async fn get_once(&self, url: &Url) -> Result<Vec<u8>> {
        let request = self.opts.get_url(&self.client, url.as_str()).send();
        let mut resp = tokio::select! {
            _ = self.stop.cancelled() => return Err(Error::Cancelled),
            r = request => r?,
        };
        if !resp.status().is_success() {
            return Err(Error::Status(resp.status()));
        }
        let mut body = Vec::new();
        loop {
            let chunk = tokio::select! {
                _ = self.stop.cancelled() => return Err(Error::Cancelled),
                c = resp.chunk() => c?,
            };
            let Some(chunk) = chunk else { break };
            body.extend_from_slice(&chunk);
            if let Some(limiter) = &self.opts.limiter {
                tokio::select! {
                    _ = self.stop.cancelled() => return Err(Error::Cancelled),
                    _ = limiter.acquire(chunk.len() as u64) => {}
                }
            }
        }
        Ok(body)
    }
}

/// One file to fetch: the header segment or a media segment.
struct Job {
    url: Url,
    key: Option<([u8; 16], [u8; 16])>,
}

struct Shared {
    fetcher: Fetcher,
    jobs: Vec<Job>,
    next: AtomicUsize,
    finished: AtomicU64,
    parts: PathBuf,
    progress: Arc<Progress>,
}

impl Shared {
    fn part(&self, index: usize) -> PathBuf {
        self.parts.join(format!("{index:06}.seg"))
    }

    /// Counts a finished segment and refreshes the size estimate: the total
    /// is unknown until the end, so it is extrapolated from what is done.
    fn record(&self, bytes: u64) {
        let downloaded = self.progress.add(bytes);
        let finished = self.finished.fetch_add(1, Ordering::Relaxed) + 1;
        self.progress
            .set_total(downloaded * self.jobs.len() as u64 / finished);
    }

    async fn work(self: Arc<Self>) -> Result<()> {
        loop {
            let index = self.next.fetch_add(1, Ordering::Relaxed);
            let Some(job) = self.jobs.get(index) else {
                return Ok(());
            };
            let path = self.part(index);
            // Kept from an earlier, interrupted run.
            if let Ok(metadata) = fs::metadata(&path).await {
                self.record(metadata.len());
                continue;
            }
            let mut data = self.fetcher.get(&job.url).await?;
            if let Some((key, iv)) = &job.key {
                data = decrypt(key, iv, data)?;
            }
            // Renamed into place so a half-written segment is never trusted.
            let tmp = engine::with_suffix(&path, ".tmp");
            fs::write(&tmp, &data).await?;
            fs::rename(&tmp, &path).await?;
            self.record(data.len() as u64);
        }
    }
}

/// Adds the header segment and the segments of `media` to `jobs`, fetching
/// the keys not seen yet.
async fn plan_track(
    fetcher: &Fetcher,
    media: Media,
    keys: &mut HashMap<Url, [u8; 16]>,
    jobs: &mut Vec<Job>,
) -> Result<()> {
    for key in media.segments.iter().filter_map(|s| s.key.as_ref()) {
        if !keys.contains_key(&key.url) {
            let bytes: [u8; 16] = fetcher
                .get(&key.url)
                .await?
                .try_into()
                .map_err(|_| unsupported("its encryption key is not 16 bytes long"))?;
            keys.insert(key.url.clone(), bytes);
        }
    }
    jobs.extend(media.init.into_iter().map(|url| Job { url, key: None }));
    jobs.extend(media.segments.into_iter().map(|segment| Job {
        key: segment.key.map(|key| (keys[&key.url], key.iv)),
        url: segment.url,
    }));
    Ok(())
}

/// Joins the finished segments `range` into `output`, in order.
async fn concatenate(shared: &Shared, range: std::ops::Range<usize>, output: &Path) -> Result<()> {
    let mut file = fs::File::create(output).await?;
    for index in range {
        file.write_all(&fs::read(shared.part(index)).await?).await?;
    }
    file.flush().await?;
    Ok(())
}

pub(crate) async fn download(
    client: &Client,
    opts: &DownloadOptions,
    progress: &Arc<Progress>,
    cancel: &CancellationToken,
) -> Result<PathBuf> {
    let fetcher = Fetcher::new(client, opts, cancel);
    let master_url = Url::parse(&opts.url).map_err(|e| unsupported(e.to_string()))?;
    let master = fetcher.text(&master_url).await?;
    let (video, audio) = match best_variant(&master_url, &master)? {
        Some(variant) => {
            let video = parse_media(&variant.video, &fetcher.text(&variant.video).await?)?;
            let audio = match variant.audio {
                Some(url) => {
                    // Joining the two tracks takes ffmpeg: better to find out
                    // it is missing now than after downloading everything.
                    let ffmpeg = Tool::Ffmpeg.locate().await?;
                    Some((parse_media(&url, &fetcher.text(&url).await?)?, ffmpeg))
                }
                None => None,
            };
            (video, audio)
        }
        None => (parse_media(&master_url, &master)?, None),
    };

    // Fragmented MP4 streams give an .mp4, MPEG-TS ones a .ts; joined tracks
    // are always written as MP4.
    let fragmented = video.init.is_some()
        || [".m4s", ".mp4"]
            .iter()
            .any(|ext| video.segments[0].url.path().ends_with(ext));
    let extension = if fragmented || audio.is_some() {
        "mp4"
    } else {
        "ts"
    };
    let stem = match &opts.file_name {
        Some(name) => name.clone(),
        None => filename::from_url(&master_url).unwrap_or_default(),
    };
    let stem = filename::sanitize(&stem);
    let name = Path::new(&stem).with_extension(extension);

    fs::create_dir_all(&opts.dir).await?;
    let (target, _claim, _) = engine::choose_target(&opts.dir.join(name), &opts.url, None, &None);
    progress.set_path(&target);
    State::marker(&opts.url).save(&target).await?;
    let parts = parts_dir(&target);
    fs::create_dir_all(&parts).await?;

    let mut keys = HashMap::new();
    let mut jobs = Vec::new();
    plan_track(&fetcher, video, &mut keys, &mut jobs).await?;
    let picture_jobs = jobs.len();
    let muxer = match audio {
        Some((audio, ffmpeg)) => {
            plan_track(&fetcher, audio, &mut keys, &mut jobs).await?;
            Some(ffmpeg)
        }
        None => None,
    };

    let shared = Arc::new(Shared {
        fetcher,
        jobs,
        next: AtomicUsize::new(0),
        finished: AtomicU64::new(0),
        parts: parts.clone(),
        progress: progress.clone(),
    });
    let mut workers = JoinSet::new();
    let connections = opts.connections.clamp(1, MAX_CONNECTIONS);
    for _ in 0..connections.min(shared.jobs.len()) {
        workers.spawn(shared.clone().work());
    }
    while let Some(joined) = workers.join_next().await {
        let outcome = joined.map_err(Error::Task).and_then(|result| result);
        if let Err(error) = outcome {
            // Stop the others; what they finished stays for the next attempt.
            shared.fetcher.stop.cancel();
            while workers.join_next().await.is_some() {}
            return Err(error);
        }
    }

    let part = engine::part_path(&target);
    let all = shared.jobs.len();
    match muxer {
        None => concatenate(&shared, 0..all, &part).await?,
        Some(ffmpeg) => {
            let (picture, sound) = (parts.join("picture.track"), parts.join("sound.track"));
            concatenate(&shared, 0..picture_jobs, &picture).await?;
            concatenate(&shared, picture_jobs..all, &sound).await?;
            ffmpeg::mux(&ffmpeg, &picture, &sound, &part, cancel).await?;
        }
    }
    progress.set_total(progress.downloaded());
    fs::rename(&part, &target).await?;
    let _ = fs::remove_dir_all(&parts).await;
    let _ = fs::remove_file(engine::state_path(&target)).await;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("https://cdn.example/video/master.m3u8?token=1").unwrap()
    }

    #[test]
    fn recognises_playlists() {
        assert!(is_playlist("https://x/a/index.M3U8?sig=1", None));
        assert!(is_playlist(
            "https://x/play",
            Some("application/vnd.apple.mpegurl")
        ));
        assert!(is_playlist(
            "https://x/play",
            Some("audio/x-mpegURL; charset=utf-8")
        ));
        assert!(!is_playlist("https://x/video.mp4", Some("video/mp4")));
    }

    #[test]
    fn reads_attribute_lists() {
        let attributes = r#"BANDWIDTH=1280000,CODECS="avc1.4d401f,mp4a.40.2",RESOLUTION=1280x720"#;
        assert_eq!(attribute(attributes, "BANDWIDTH"), Some("1280000"));
        assert_eq!(
            attribute(attributes, "CODECS"),
            Some("avc1.4d401f,mp4a.40.2")
        );
        assert_eq!(attribute(attributes, "resolution"), Some("1280x720"));
        assert_eq!(attribute(attributes, "AUDIO"), None);
    }

    #[test]
    fn picks_the_highest_bandwidth_variant() {
        let master = "#EXTM3U\n\
            #EXT-X-STREAM-INF:BANDWIDTH=800000\nlow/index.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=2400000,RESOLUTION=1280x720\nhigh/index.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1200000\nhttps://other.example/mid.m3u8\n";
        let best = best_variant(&base(), master).unwrap().unwrap();
        assert_eq!(
            best.video.as_str(),
            "https://cdn.example/video/high/index.m3u8"
        );
        assert_eq!(best.audio, None);

        let media = "#EXTM3U\n#EXTINF:4,\na.ts\n#EXT-X-ENDLIST\n";
        assert_eq!(best_variant(&base(), media).unwrap(), None);
    }

    #[test]
    fn finds_the_sound_track_of_the_chosen_variant() {
        let master = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"low\",NAME=\"en\",URI=\"low.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"hi\",NAME=\"fr\",URI=\"fr.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"hi\",NAME=\"en\",DEFAULT=YES,URI=\"en.m3u8\"\n\
            #EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"hi\",NAME=\"en\",URI=\"subs.m3u8\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=800000,AUDIO=\"low\"\nsmall.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=900000,AUDIO=\"hi\"\nbig.m3u8\n";
        let best = best_variant(&base(), master).unwrap().unwrap();
        assert_eq!(best.video.as_str(), "https://cdn.example/video/big.m3u8");
        assert_eq!(
            best.audio.unwrap().as_str(),
            "https://cdn.example/video/en.m3u8"
        );

        // An audio group without playlists means the sound is in the picture's.
        let muxed = "#EXTM3U\n\
            #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"en\"\n\
            #EXT-X-STREAM-INF:BANDWIDTH=800000,AUDIO=\"a\"\nvideo.m3u8\n";
        assert_eq!(best_variant(&base(), muxed).unwrap().unwrap().audio, None);
    }

    #[test]
    fn parses_segments_keys_and_header() {
        let playlist = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:7\n\
            #EXT-X-MAP:URI=\"init.mp4\"\n\
            #EXTINF:4,\nclear.m4s\n\
            #EXT-X-KEY:METHOD=AES-128,URI=\"/keys/k1\",IV=0x000102030405060708090a0b0c0d0e0f\n\
            #EXTINF:4,\nsecret1.m4s\n\
            #EXT-X-KEY:METHOD=AES-128,URI=\"/keys/k2\"\n\
            #EXTINF:4,\nsecret2.m4s\n\
            #EXT-X-KEY:METHOD=NONE\n\
            #EXTINF:4,\nclear2.m4s\n#EXT-X-ENDLIST\n";
        let media = parse_media(&base(), playlist).unwrap();

        assert_eq!(
            media.init.unwrap().as_str(),
            "https://cdn.example/video/init.mp4"
        );
        assert_eq!(media.segments.len(), 4);
        assert_eq!(media.segments[0].key, None);
        let explicit = media.segments[1].key.as_ref().unwrap();
        assert_eq!(explicit.url.as_str(), "https://cdn.example/keys/k1");
        assert_eq!(
            explicit.iv,
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]
        );
        // The third segment has sequence number 9, which is its IV.
        let implicit = media.segments[2].key.as_ref().unwrap();
        assert_eq!(implicit.iv, 9u128.to_be_bytes());
        assert_eq!(media.segments[3].key, None);
    }

    #[test]
    fn refuses_what_it_cannot_download_correctly() {
        let refused =
            |playlist: &str| matches!(parse_media(&base(), playlist), Err(Error::Stream(_)));
        assert!(refused("#EXTM3U\n#EXTINF:4,\na.ts\n"), "live");
        assert!(refused("#EXTM3U\n#EXT-X-ENDLIST\n"), "empty");
        assert!(
            refused(
                "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\"\n#EXTINF:4,\na.ts\n#EXT-X-ENDLIST\n"
            ),
            "DRM"
        );
        assert!(
            refused("#EXTM3U\n#EXT-X-BYTERANGE:100@0\na.ts\n#EXT-X-ENDLIST\n"),
            "byte ranges"
        );
    }
}
