//! UI-independent download engine: parallel HTTP range segments that are
//! re-split as connections free up, automatic retries, resumable state, and a
//! persistent queue running several downloads at once. Front-ends (CLI, GUI,
//! browser bridge) only talk to this crate.

mod engine;
mod filename;
mod hls;
mod limiter;
mod manager;

pub use engine::{DownloadOptions, Error, Progress, Result, default_client, download};
pub use limiter::RateLimiter;
pub use manager::{
    APP_NAME, DownloadInfo, Manager, NewDownload, Schedule, Settings, Status, data_dir,
    database_path, default_download_dir, enqueue,
};
pub use tokio_util::sync::CancellationToken;
