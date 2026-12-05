//! BitTorrent downloads, from a magnet link or a `.torrent` file. The
//! protocol itself is librqbit's work; this module drives one session per
//! download and reports its progress.
//!
//! Data is written straight to its final place (a file, or a folder for a
//! torrent of several files). An interrupted download is resumed by checking
//! what is already there. Pieces are shared with other peers while the
//! download runs, as the protocol expects. Sharing stops when it ends,
//! unless the download asks to go on (`DownloadOptions::seed`).

use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use librqbit::limits::LimitsConfig;
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, DhtSessionConfig, ListenerOptions, Session,
    SessionOptions,
};
use reqwest::Client;
use tokio::fs;
use tokio_util::sync::CancellationToken;

use crate::engine::{DownloadOptions, Error, Progress, Result};

pub(crate) enum Source {
    Magnet(String),
    /// The bytes of a `.torrent` file.
    File(Vec<u8>),
}

/// One file of a torrent, as offered for selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TorrentFile {
    /// Path inside the torrent.
    pub name: String,
    pub size: u64,
}

/// Whether `url` plainly names a torrent: a magnet link or a `.torrent` file.
pub fn is_torrent_link(url: &str) -> bool {
    is_magnet(url) || is_torrent_file(url, None)
}

pub(crate) fn is_magnet(url: &str) -> bool {
    url.get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("magnet:"))
}

pub(crate) fn is_torrent_file(url: &str, content_type: Option<&str>) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.to_ascii_lowercase().ends_with(".torrent")
        || content_type.is_some_and(|t| t.to_ascii_lowercase().contains("x-bittorrent"))
}

/// The address under which a `.torrent` file on this computer is queued.
pub fn local_torrent_url(path: &Path) -> Option<String> {
    let is_torrent = path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("torrent"));
    let url = reqwest::Url::from_file_path(path).ok()?;
    is_torrent.then(|| url.to_string())
}

/// The `.torrent` file on this computer that `url` stands for, if any.
pub(crate) fn local_file(url: &str) -> Option<PathBuf> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let path = (parsed.scheme() == "file").then(|| parsed.to_file_path().ok())??;
    local_torrent_url(&path).map(|_| path)
}

/// The name a magnet link announces (`dn=`), to show before the torrent's
/// own description has been fetched.
pub(crate) fn magnet_name(url: &str) -> Option<String> {
    let query = url.split_once('?')?.1;
    let name = query.split('&').find_map(|pair| pair.strip_prefix("dn="))?;
    let name = percent_encoding::percent_decode_str(&name.replace('+', " "))
        .decode_utf8_lossy()
        .into_owned();
    (!name.trim().is_empty()).then_some(name)
}

fn failed(error: impl std::fmt::Display) -> Error {
    Error::Torrent(format!("{error:#}"))
}

/// A session for one download: nothing is remembered between runs (the
/// queue does that).
async fn session(opts: &DownloadOptions) -> Result<Arc<Session>> {
    fs::create_dir_all(&opts.dir).await?;
    match (
        session_on(opts, opts.torrent_listen).await,
        opts.torrent_listen,
    ) {
        // The port asked for is taken, most likely by another torrent of
        // ours: any other one will do.
        (Err(_), Some(mut address)) if address.port() != 0 => {
            address.set_port(0);
            session_on(opts, Some(address)).await
        }
        (outcome, _) => outcome,
    }
}

async fn session_on(
    opts: &DownloadOptions,
    listen: Option<std::net::SocketAddr>,
) -> Result<Arc<Session>> {
    let limit = |bytes: u64| NonZeroU32::new(bytes.min(u32::MAX as u64) as u32);
    let session_options = SessionOptions {
        dht: opts.torrent_discovery.then(|| DhtSessionConfig {
            persistence: None,
            ..DhtSessionConfig::default()
        }),
        disable_trackers: !opts.torrent_discovery,
        disable_local_service_discovery: !opts.torrent_discovery,
        persistence: None,
        fastresume: false,
        listen: listen.map(|address| ListenerOptions {
            listen_addr: address,
            enable_upnp_port_forwarding: address.ip().is_unspecified(),
            ..ListenerOptions::default()
        }),
        ratelimits: LimitsConfig {
            download_bps: limit(opts.limiter.as_ref().map_or(0, |limiter| limiter.rate())),
            upload_bps: limit(opts.upload_limit),
        },
        ..SessionOptions::default()
    };
    Session::new_with_opts(opts.dir.clone(), session_options)
        .await
        .map_err(failed)
}

fn add_options(opts: &DownloadOptions) -> AddTorrentOptions {
    AddTorrentOptions {
        // Files left by an earlier attempt are checked and completed.
        overwrite: true,
        initial_peers: (!opts.peers.is_empty()).then(|| opts.peers.clone()),
        only_files: opts.only_files.clone(),
        ..AddTorrentOptions::default()
    }
}

/// Lists the files of the torrent `opts.url` stands for (a magnet link, or
/// the address of a `.torrent` file), in the order `only_files` counts them.
/// For a magnet link this waits for a peer to send the description.
pub async fn torrent_contents(
    client: &Client,
    opts: &DownloadOptions,
    cancel: &CancellationToken,
) -> Result<Vec<TorrentFile>> {
    let listing = async {
        let source = if is_magnet(&opts.url) {
            Source::Magnet(opts.url.clone())
        } else if let Some(file) = local_file(&opts.url) {
            Source::File(fs::read(file).await?)
        } else {
            let response = opts.get_url(client, &opts.url).send().await?;
            Source::File(response.error_for_status()?.bytes().await?.to_vec())
        };
        let session = session(opts).await?;
        let listed = session
            .add_torrent(
                source.torrent(),
                Some(AddTorrentOptions {
                    list_only: true,
                    ..add_options(opts)
                }),
            )
            .await;
        session.stop().await;
        let AddTorrentResponse::ListOnly(listed) = listed.map_err(failed)? else {
            return Err(failed("the torrent could not be read"));
        };
        Ok(listed
            .info
            .iter_file_details()
            .map(|file| TorrentFile {
                name: file
                    .filename
                    .to_pathbuf()
                    .to_string_lossy()
                    .replace('\\', "/"),
                size: file.len,
            })
            .collect())
    };
    tokio::select! {
        _ = cancel.cancelled() => Err(Error::Cancelled),
        files = listing => files,
    }
}

impl Source {
    fn torrent(&self) -> AddTorrent<'_> {
        match self {
            Source::Magnet(link) => AddTorrent::from_url(link.as_str()),
            Source::File(bytes) => AddTorrent::from_bytes(bytes.clone()),
        }
    }
}

pub(crate) async fn download(
    source: Source,
    opts: &DownloadOptions,
    progress: &Arc<Progress>,
    cancel: &CancellationToken,
) -> Result<PathBuf> {
    let session = session(opts).await?;
    let outcome = tokio::select! {
        _ = cancel.cancelled() => Err(Error::Cancelled),
        outcome = run(&session, source, opts, progress) => outcome,
    };
    match (outcome, &opts.seed) {
        (Ok((target, handle)), Some(seed)) => {
            // Set before returning, so that the caller never sees a finished
            // download that is not yet known to be shared.
            progress.set_seeding(true);
            let (seed, progress) = (seed.clone(), progress.clone());
            tokio::spawn(async move {
                tokio::select! {
                    _ = seed.stop.cancelled() => {}
                    _ = share(&handle, seed.ratio_percent, &progress) => {}
                }
                progress.set_upload_speed(0);
                session.stop().await;
                progress.set_seeding(false);
            });
            Ok(target)
        }
        (outcome, _) => {
            progress.set_upload_speed(0);
            session.stop().await;
            outcome.map(|(target, _)| target)
        }
    }
}

type Handle = Arc<librqbit::ManagedTorrent>;

fn upload_speed(stats: &librqbit::TorrentStats) -> u64 {
    let megabytes = stats
        .live
        .as_ref()
        .map_or(0.0, |live| live.upload_speed.mbps);
    (megabytes * 1024.0 * 1024.0) as u64
}

/// Whether enough has been sent: `percent` of what was downloaded.
fn shared_enough(uploaded: u64, downloaded: u64, percent: u32) -> bool {
    percent > 0 && uploaded as u128 * 100 >= downloaded as u128 * percent as u128
}

/// Reports the upload speed of a finished torrent until enough was sent.
async fn share(handle: &Handle, ratio_percent: u32, progress: &Progress) {
    loop {
        let stats = handle.stats();
        progress.set_upload_speed(upload_speed(&stats));
        if stats.error.is_some()
            || shared_enough(stats.uploaded_bytes, stats.progress_bytes, ratio_percent)
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn run(
    session: &Arc<Session>,
    source: Source,
    opts: &DownloadOptions,
    progress: &Progress,
) -> Result<(PathBuf, Handle)> {
    // For a magnet link this waits for a peer to send the description.
    let handle = session
        .add_torrent(source.torrent(), Some(add_options(opts)))
        .await
        .map_err(failed)?
        .into_handle()
        .ok_or_else(|| failed("the torrent could not be started"))?;

    // One file is saved as itself, several in the folder the session made.
    let files = handle
        .with_metadata(|metadata| {
            metadata
                .file_infos
                .iter()
                .map(|file| file.relative_filename.clone())
                .collect::<Vec<_>>()
        })
        .map_err(failed)?;
    let folder = handle.output_folder().to_path_buf();
    let target = match files.as_slice() {
        [only] => folder.join(only),
        _ => folder,
    };
    progress.set_path(&target);

    loop {
        let stats = handle.stats();
        progress.set_total(stats.total_bytes);
        progress.set_downloaded(stats.progress_bytes);
        progress.set_upload_speed(upload_speed(&stats));
        if let Some(error) = stats.error {
            return Err(failed(error));
        }
        if stats.finished {
            return Ok((target, handle));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sharing_stops_at_the_ratio_asked_for() {
        assert!(!shared_enough(u64::MAX, 10, 0), "0 means no limit");
        assert!(!shared_enough(99, 100, 100));
        assert!(shared_enough(100, 100, 100));
        assert!(shared_enough(150, 100, 150) && !shared_enough(149, 100, 150));
        assert!(shared_enough(u64::MAX, u64::MAX, 100), "no overflow");
    }

    #[test]
    fn recognises_torrents() {
        assert!(is_magnet("magnet:?xt=urn:btih:abc") && is_magnet("MAGNET:?xt=urn:btih:abc"));
        assert!(!is_magnet("https://x.org/magnet:") && !is_magnet("mag"));
        assert!(is_torrent_file("https://x.org/a/Debian.TORRENT?x=1", None));
        assert!(is_torrent_file(
            "https://x.org/get?id=1",
            Some("application/x-bittorrent")
        ));
        assert!(!is_torrent_file(
            "https://x.org/a.zip",
            Some("application/zip")
        ));

        let link = "magnet:?xt=urn:btih:abc&dn=My+film%20%282026%29.mkv&tr=udp://t.org";
        assert_eq!(magnet_name(link).as_deref(), Some("My film (2026).mkv"));
        assert_eq!(magnet_name("magnet:?xt=urn:btih:abc"), None);
        assert_eq!(magnet_name("magnet:?xt=urn:btih:abc&dn="), None);

        let file = std::env::temp_dir().join("My linux.torrent");
        let url = local_torrent_url(&file).unwrap();
        assert!(url.starts_with("file://") && url.contains("My%20linux.torrent"));
        assert_eq!(local_file(&url), Some(file));
        assert_eq!(
            local_torrent_url(&std::env::temp_dir().join("notes.txt")),
            None
        );
        assert_eq!(local_file("file:///etc/passwd"), None);
        assert_eq!(local_file("https://x.org/a.torrent"), None);
    }
}
