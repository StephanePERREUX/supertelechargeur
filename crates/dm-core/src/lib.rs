//! UI-independent download engine: parallel HTTP range segments that are
//! re-split as connections free up, automatic retries, resumable state, and a
//! persistent queue running several downloads at once. Front-ends (CLI, GUI,
//! browser bridge) only talk to this crate.

mod archive;
mod command;
mod dash;
mod engine;
mod ffmpeg;
mod filename;
mod ftp;
mod grab;
mod hls;
mod kind;
mod limiter;
mod manager;
mod mirror;
mod sources;
mod torrent;
mod update;

pub use archive::{extract, is_archive};
pub use command::FILE_PLACEHOLDER;
pub use engine::{
    DownloadOptions, Error, Progress, Result, Seed, client_with_proxy, default_client, download,
    is_ffmpeg_missing,
};
pub use ffmpeg::{
    can_install as can_install_ffmpeg, find as find_ffmpeg, install as install_ffmpeg,
};
pub use grab::{GrabOptions, GrabProgress, GrabbedFile, grab};
pub use kind::FileKind;
pub use limiter::RateLimiter;
pub use manager::{
    APP_NAME, DownloadInfo, Manager, NewDownload, Queue, Schedule, Settings, Status, data_dir,
    database_path, default_download_dir, enqueue,
};
pub use mirror::{DEFAULT_SEARCH, find_copies};
pub use reqwest::Client;
pub use sources::{SourceInfo, SourceState};
pub use tokio_util::sync::CancellationToken;
pub use torrent::{TorrentFile, is_torrent_link, local_torrent_url, torrent_contents};
pub use update::{Installer, RELEASES_PAGE, Update, check_update, update_url};
