//! The download queue: several downloads at once, pause / resume / remove,
//! all persisted in SQLite so the list survives a restart.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::Client;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio_util::sync::CancellationToken;

use crate::engine::{self, DownloadOptions, Error, Progress, Result};
use crate::kind::FileKind;
use crate::limiter::RateLimiter;
use crate::sources::{SourceInfo, SourceState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Queued,
    Running,
    Paused,
    Completed,
    Failed,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Running => "running",
            Status::Paused => "paused",
            Status::Completed => "completed",
            Status::Failed => "failed",
        }
    }

    fn parse(text: &str) -> Self {
        match text {
            "paused" => Status::Paused,
            "completed" => Status::Completed,
            "failed" => Status::Failed,
            // A download that was running when the app stopped goes back in the queue.
            _ => Status::Queued,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// Downloads running at the same time.
    pub max_concurrent: usize,
    /// Connections per download.
    pub connections: usize,
    /// Global cap in bytes per second; 0 means unlimited.
    pub speed_limit: u64,
    /// Where new downloads are saved by default.
    pub download_dir: PathBuf,
    /// Interface language code ("en", "fr"); empty follows the system.
    #[serde(default)]
    pub language: String,
    /// When set, downloads only run inside this daily window.
    #[serde(default)]
    pub schedule: Option<Schedule>,
    /// Dark interface.
    #[serde(default)]
    pub dark: bool,
    /// Proxy for web downloads; empty to follow the system's settings.
    #[serde(default)]
    pub proxy: String,
    /// Save videos, music, documents... each in a folder of their own.
    #[serde(default)]
    pub sort_by_type: bool,
    /// Command started for every finished download; `{file}` stands for the
    /// file. Empty for none.
    #[serde(default)]
    pub on_complete: String,
    /// Interface elements (columns, toolbar buttons) switched away from
    /// their default visibility. Opaque to the queue.
    #[serde(default)]
    pub toggled: Vec<String>,
    /// Queues besides the main one, whose limits are `max_concurrent` and
    /// `schedule` above.
    #[serde(default)]
    pub queues: Vec<Queue>,
    /// BitTorrent: cap on what is sent to other peers, in bytes per second;
    /// 0 for none.
    #[serde(default)]
    pub upload_limit: u64,
    /// BitTorrent: accept connections from other peers, which opens a port.
    #[serde(default)]
    pub torrent_incoming: bool,
    /// BitTorrent: the port to accept them on; 0 for any free one. When
    /// several torrents run, the others take a free one.
    #[serde(default)]
    pub torrent_port: u16,
    /// BitTorrent: keep sharing a torrent once it is downloaded.
    #[serde(default)]
    pub seed: bool,
    /// BitTorrent: stop sharing once this much has been sent, as a
    /// percentage of what was downloaded; 0 for no limit.
    #[serde(default = "default_seed_ratio")]
    pub seed_ratio: u32,
    /// Look for a newer version when the app starts.
    #[serde(default = "yes")]
    pub check_updates: bool,
    /// Offer to unpack an archive when its download finishes.
    #[serde(default = "yes")]
    pub offer_extract: bool,
    /// Use the mirrors servers announce for their files.
    #[serde(default = "yes")]
    pub mirrors: bool,
    /// Search engine asked for copies of a file, with `{query}` for the
    /// words; empty for the usual one. Only used on request.
    #[serde(default)]
    pub search_url: String,
}

fn yes() -> bool {
    true
}

fn default_seed_ratio() -> u32 {
    100
}

/// A named queue: its downloads run side by side up to its own limit, and
/// only inside its own time window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Queue {
    /// Never 0, which is the main queue.
    pub id: u32,
    pub name: String,
    pub max_concurrent: usize,
    pub schedule: Option<Schedule>,
}

/// A daily time window, in minutes since midnight. A window whose stop is
/// before its start runs past midnight (22:00 to 06:00).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub start: u16,
    pub stop: u16,
}

impl Schedule {
    pub fn contains(&self, minute: u16) -> bool {
        if self.start <= self.stop {
            (self.start..self.stop).contains(&minute)
        } else {
            minute >= self.start || minute < self.stop
        }
    }
}

impl Settings {
    pub fn with_dir(download_dir: impl Into<PathBuf>) -> Self {
        Self {
            max_concurrent: 3,
            connections: 8,
            speed_limit: 0,
            download_dir: download_dir.into(),
            language: String::new(),
            schedule: None,
            dark: false,
            proxy: String::new(),
            sort_by_type: false,
            on_complete: String::new(),
            toggled: Vec::new(),
            queues: Vec::new(),
            upload_limit: 0,
            torrent_incoming: false,
            torrent_port: 0,
            seed: false,
            seed_ratio: default_seed_ratio(),
            check_updates: true,
            offer_extract: true,
            mirrors: true,
            search_url: String::new(),
        }
    }

    /// The queue a download marked `queue` really belongs to: the main one
    /// when its own no longer exists.
    pub fn queue_of(&self, queue: u32) -> u32 {
        match self.queues.iter().any(|q| q.id == queue) {
            true => queue,
            false => 0,
        }
    }

    /// How many downloads of `queue` may run at once, and when.
    pub fn queue_limits(&self, queue: u32) -> (usize, Option<Schedule>) {
        match self.queues.iter().find(|q| q.id == queue) {
            Some(queue) => (queue.max_concurrent.max(1), queue.schedule),
            None => (self.max_concurrent.max(1), self.schedule),
        }
    }

    /// An id no queue uses yet.
    pub fn free_queue_id(&self) -> u32 {
        self.queues.iter().map(|q| q.id).max().unwrap_or(0) + 1
    }
}

#[derive(Debug, Clone, Default)]
pub struct NewDownload {
    pub url: String,
    pub dir: PathBuf,
    pub file_name: Option<String>,
    pub headers: Vec<(String, String)>,
    pub sha256: Option<String>,
    /// The queue it waits in; 0 is the main one.
    pub queue: u32,
    /// BitTorrent: the files to download, `None` for all.
    pub only_files: Option<Vec<usize>>,
    /// Other addresses of the same file.
    pub mirrors: Vec<String>,
}

/// A snapshot of one download, for display.
#[derive(Debug, Clone)]
pub struct DownloadInfo {
    pub id: i64,
    pub url: String,
    pub name: String,
    pub dir: PathBuf,
    pub status: Status,
    pub downloaded: u64,
    pub total: Option<u64>,
    /// Bytes per second, 0 unless running.
    pub speed: u64,
    /// Bytes per second sent to other peers (BitTorrent), 0 unless running.
    pub upload_speed: u64,
    /// A finished torrent still being shared; pausing it stops that.
    pub seeding: bool,
    pub queue: u32,
    pub error: Option<String>,
    /// The finished file once completed; where it will be before that.
    pub path: Option<PathBuf>,
    /// Other addresses of the same file, as given or found so far.
    pub mirrors: Vec<String>,
    /// Where the data is coming from, while it runs.
    pub sources: Vec<SourceInfo>,
}

struct Entry {
    id: i64,
    request: NewDownload,
    status: Status,
    downloaded: u64,
    total: Option<u64>,
    error: Option<String>,
    path: Option<PathBuf>,
    /// Present while a task is alive, which can outlast `Status::Running`
    /// for the moment a paused download takes to wind down.
    task: Option<Task>,
    /// Present while a finished torrent is shared: its token stops that.
    seeding: Option<Task>,
    removed: bool,
    speed: SpeedMeter,
}

struct Task {
    progress: Arc<Progress>,
    cancel: CancellationToken,
}

#[derive(Default)]
struct SpeedMeter {
    last: Option<(Instant, u64)>,
    speed: f64,
}

impl SpeedMeter {
    const WINDOW: Duration = Duration::from_millis(400);

    fn update(&mut self, bytes: u64) -> u64 {
        let now = Instant::now();
        match self.last {
            None => self.last = Some((now, bytes)),
            Some((then, before)) if now - then >= Self::WINDOW => {
                let instant = bytes.saturating_sub(before) as f64 / (now - then).as_secs_f64();
                self.speed = if self.speed == 0.0 {
                    instant
                } else {
                    0.6 * self.speed + 0.4 * instant
                };
                self.last = Some((now, bytes));
            }
            Some(_) => {}
        }
        self.speed as u64
    }
}

struct Inner {
    db: Connection,
    entries: Vec<Entry>,
    settings: Settings,
    /// Highest download id already looked at by `poll_external`.
    seen: i64,
    /// Queues a schedule is keeping from running right now.
    closed: HashSet<u32>,
    /// Local time of day when last told, in minutes.
    minute: Option<u16>,
    stopped: bool,
}

struct Shared {
    inner: Mutex<Inner>,
    client: Mutex<Client>,
    limiter: Arc<RateLimiter>,
    handle: Handle,
}

/// Cheap to clone; every clone drives the same queue.
#[derive(Clone)]
pub struct Manager {
    shared: Arc<Shared>,
}

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS downloads (
        id         INTEGER PRIMARY KEY AUTOINCREMENT,
        url        TEXT NOT NULL,
        dir        TEXT NOT NULL,
        file_name  TEXT,
        headers    TEXT NOT NULL DEFAULT '[]',
        sha256     TEXT,
        status     TEXT NOT NULL DEFAULT 'queued',
        downloaded INTEGER NOT NULL DEFAULT 0,
        total      INTEGER,
        error      TEXT,
        path       TEXT
    );
    CREATE TABLE IF NOT EXISTS settings (
        key   TEXT PRIMARY KEY,
        value TEXT NOT NULL
    );
";

fn path_text(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The product name, as shown to people.
pub const APP_NAME: &str = "SuperTéléchargeur";
/// The name of the data folder: plain letters travel better in paths.
const DATA_FOLDER: &str = "SuperTelechargeur";

/// Where the queue and its settings live. `SUPERTELECHARGEUR_DATA_DIR` relocates it,
/// for portable installs and tests.
pub fn data_dir() -> PathBuf {
    std::env::var_os("SUPERTELECHARGEUR_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::data_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(DATA_FOLDER)
        })
}

/// The queue database inside [`data_dir`].
pub fn database_path() -> PathBuf {
    data_dir().join("downloads.db")
}

/// The user's Downloads folder, or the closest thing to it.
pub fn default_download_dir() -> PathBuf {
    dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Queues a download from another process (the browser bridge). A running
/// [`Manager`] picks it up on its next [`Manager::poll_external`]; otherwise
/// it starts the next time the queue is opened. An empty `request.dir` means
/// "wherever the user saves downloads". An address that is already waiting
/// or being downloaded is not queued again: the id is that download's.
pub fn enqueue(db_path: &Path, mut request: NewDownload) -> Result<i64> {
    let db = open_db(db_path)?;
    let settings = match saved_settings(&db)? {
        Some(settings) => settings,
        None => Settings::with_dir(default_download_dir()),
    };
    place(&mut request, &settings);
    // A link clicked twice must not be fetched twice at the same time.
    let pending: Option<i64> = db
        .query_row(
            "SELECT id FROM downloads
             WHERE url = ?1 AND status IN ('queued', 'running') ORDER BY id LIMIT 1",
            [&request.url],
            |row| row.get(0),
        )
        .optional()?;
    match pending {
        Some(id) => Ok(id),
        None => Ok(insert_request(&db, &request)?),
    }
}

/// Decides the folder of a new download: the usual one unless another was
/// asked for, and inside it the folder of the file's type when sorting is on.
fn place(request: &mut NewDownload, settings: &Settings) {
    if request.dir.as_os_str().is_empty() {
        request.dir = settings.download_dir.clone();
    }
    if settings.sort_by_type
        && request.dir == settings.download_dir
        && let Some(kind) = FileKind::of_download(&request.url, request.file_name.as_deref())
    {
        request.dir.push(kind.folder());
    }
}

fn open_db(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let db = Connection::open(path)?;
    db.execute_batch(SCHEMA)?;
    // Columns that came after the first version.
    for (column, declaration) in [
        ("queue", "INTEGER NOT NULL DEFAULT 0"),
        ("only_files", "TEXT"),
        ("mirrors", "TEXT NOT NULL DEFAULT '[]'"),
    ] {
        let known: bool = db.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('downloads') WHERE name = ?1",
            [column],
            |row| row.get(0),
        )?;
        if !known {
            db.execute_batch(&format!(
                "ALTER TABLE downloads ADD COLUMN {column} {declaration}"
            ))?;
        }
    }
    Ok(db)
}

fn saved_settings(db: &Connection) -> rusqlite::Result<Option<Settings>> {
    let json = db
        .query_row(
            "SELECT value FROM settings WHERE key = 'settings'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    Ok(json.and_then(|json| serde_json::from_str(&json).ok()))
}

fn insert_request(db: &Connection, request: &NewDownload) -> rusqlite::Result<i64> {
    let headers = serde_json::to_string(&request.headers).expect("headers serialise");
    db.execute(
        "INSERT INTO downloads (url, dir, file_name, headers, sha256, queue, only_files,
                                mirrors)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            request.url,
            path_text(&request.dir),
            request.file_name,
            headers,
            request.sha256,
            request.queue,
            request
                .only_files
                .as_ref()
                .map(|files| serde_json::to_string(files).expect("indices serialise")),
            mirrors_text(&request.mirrors),
        ],
    )?;
    Ok(db.last_insert_rowid())
}

fn mirrors_text(mirrors: &[String]) -> String {
    serde_json::to_string(mirrors).expect("addresses serialise")
}

/// Reads the downloads whose id is greater than `after`, oldest first.
fn load_entries(db: &Connection, after: i64) -> rusqlite::Result<Vec<Entry>> {
    let mut query = db.prepare(
        "SELECT id, url, dir, file_name, headers, sha256, status, downloaded, total, error, path,
                queue, only_files, mirrors
         FROM downloads WHERE id > ?1 ORDER BY id",
    )?;
    let rows = query.query_map([after], |row| {
        Ok(Entry {
            id: row.get(0)?,
            request: NewDownload {
                url: row.get(1)?,
                dir: PathBuf::from(row.get::<_, String>(2)?),
                file_name: row.get(3)?,
                headers: serde_json::from_str(&row.get::<_, String>(4)?).unwrap_or_default(),
                sha256: row.get(5)?,
                queue: row.get(11)?,
                only_files: row
                    .get::<_, Option<String>>(12)?
                    .and_then(|files| serde_json::from_str(&files).ok()),
                mirrors: serde_json::from_str(&row.get::<_, String>(13)?).unwrap_or_default(),
            },
            status: Status::parse(&row.get::<_, String>(6)?),
            downloaded: row.get::<_, i64>(7)? as u64,
            total: row.get::<_, Option<i64>>(8)?.map(|n| n as u64),
            error: row.get(9)?,
            path: row.get::<_, Option<String>>(10)?.map(PathBuf::from),
            task: None,
            seeding: None,
            removed: false,
            speed: SpeedMeter::default(),
        })
    })?;
    rows.collect()
}

impl Manager {
    /// Opens (or creates) the queue stored at `db_path` and restarts whatever
    /// was in progress. `defaults` only applies until settings have been saved.
    /// Downloads run on `handle`'s runtime.
    pub fn open(db_path: &Path, handle: Handle, defaults: Settings) -> Result<Self> {
        let db = open_db(db_path)?;
        let settings = saved_settings(&db)?.unwrap_or(defaults);
        let entries = load_entries(&db, 0)?;
        let seen = entries.last().map_or(0, |entry| entry.id);

        // A proxy that no longer parses must not keep the app from starting.
        let client =
            engine::client_with_proxy(&settings.proxy).or_else(|_| engine::default_client())?;
        let manager = Self {
            shared: Arc::new(Shared {
                limiter: Arc::new(RateLimiter::new(settings.speed_limit)),
                inner: Mutex::new(Inner {
                    db,
                    entries,
                    closed: HashSet::new(),
                    minute: None,
                    settings,
                    seen,
                    stopped: false,
                }),
                client: Mutex::new(client),
                handle,
            }),
        };
        manager.shared.inner.lock().unwrap().refresh_windows();
        manager.shared.schedule();
        Ok(manager)
    }

    /// Queues a download; it starts as soon as a slot is free.
    pub fn add(&self, mut request: NewDownload) -> Result<i64> {
        let id = {
            let mut inner = self.shared.inner.lock().unwrap();
            place(&mut request, &inner.settings);
            let id = insert_request(&inner.db, &request)?;
            inner.entries.push(Entry {
                id,
                request,
                status: Status::Queued,
                downloaded: 0,
                total: None,
                error: None,
                path: None,
                task: None,
                seeding: None,
                removed: false,
                speed: SpeedMeter::default(),
            });
            id
        };
        self.shared.schedule();
        Ok(id)
    }

    /// Adopts downloads another process queued with [`enqueue`]. Cheap enough
    /// to call on every interface refresh.
    pub fn poll_external(&self) {
        {
            let mut inner = self.shared.inner.lock().unwrap();
            let rows = match load_entries(&inner.db, inner.seen) {
                Ok(rows) => rows,
                Err(error) => return report(Err::<(), _>(error)),
            };
            for entry in rows {
                inner.seen = entry.id;
                // Our own additions are in the database too.
                if !inner.entries.iter().any(|known| known.id == entry.id) {
                    inner.entries.push(entry);
                }
            }
        }
        self.shared.schedule();
    }

    /// Tells the queue the local time of day, in minutes since midnight, so
    /// it can follow the schedule: outside the window running downloads go
    /// back to waiting, inside it they start again. Call it regularly.
    pub fn apply_schedule(&self, minute: u16) {
        {
            let mut inner = self.shared.inner.lock().unwrap();
            inner.minute = Some(minute);
            inner.refresh_windows();
        }
        self.shared.schedule();
    }

    /// Moves a download to another queue (0 is the main one). A running
    /// download carries on; the queue's limits apply from its next start.
    pub fn move_to_queue(&self, id: i64, queue: u32) {
        {
            let mut inner = self.shared.inner.lock().unwrap();
            let queue = inner.settings.queue_of(queue);
            if let Some(entry) = inner.entries.iter_mut().find(|e| e.id == id) {
                entry.request.queue = queue;
                report(inner.db.execute(
                    "UPDATE downloads SET queue = ?2 WHERE id = ?1",
                    params![id, queue],
                ));
            }
        }
        self.shared.schedule();
    }

    /// Stops a running or queued download; its progress is kept. On a
    /// finished torrent, stops sharing it.
    pub fn pause(&self, id: i64) {
        self.shared.with_entry(id, |entry| {
            entry.stop_seeding();
            if matches!(entry.status, Status::Running | Status::Queued) {
                entry.status = Status::Paused;
                if let Some(task) = &entry.task {
                    task.cancel.cancel();
                }
            }
        });
        self.shared.schedule();
    }

    /// Replaces the other addresses of a download. A running one starts again
    /// from where it is to use them, and one that failed gets another chance
    /// when an address is new.
    pub fn set_mirrors(&self, id: i64, mirrors: Vec<String>) {
        {
            let mut inner = self.shared.inner.lock().unwrap();
            let Some(index) = inner.entries.iter().position(|e| e.id == id) else {
                return;
            };
            let entry = &mut inner.entries[index];
            if entry.request.mirrors == mirrors || entry.status == Status::Completed {
                return;
            }
            let more = mirrors.iter().any(|m| !entry.request.mirrors.contains(m));
            entry.request.mirrors = mirrors;
            match (entry.status, &entry.task) {
                (Status::Running, Some(task)) => {
                    task.cancel.cancel();
                    entry.status = Status::Queued;
                }
                (Status::Failed, _) if more => {
                    entry.status = Status::Queued;
                    entry.error = None;
                }
                _ => {}
            }
            inner.persist(&inner.entries[index]);
        }
        self.shared.schedule();
    }

    /// What [`crate::find_copies`] needs to look for copies of a download:
    /// how it is fetched, and where it is being saved.
    pub fn description(&self, id: i64) -> Option<(DownloadOptions, Option<PathBuf>)> {
        let inner = self.shared.inner.lock().unwrap();
        let entry = inner.entries.iter().find(|e| e.id == id)?;
        let mut opts = DownloadOptions::new(&entry.request.url, &entry.request.dir);
        opts.headers = entry.request.headers.clone();
        opts.sha256 = entry.request.sha256.clone();
        opts.mirrors = entry.request.mirrors.clone();
        Some((opts, entry.path.clone()))
    }

    /// Puts a paused or failed download back in the queue.
    pub fn resume(&self, id: i64) {
        self.shared.with_entry(id, |entry| {
            if matches!(entry.status, Status::Paused | Status::Failed) {
                entry.status = Status::Queued;
                entry.error = None;
            }
        });
        self.shared.schedule();
    }

    /// Takes a download off the list and deletes its partial data. A finished
    /// file is never deleted.
    pub fn remove(&self, id: i64) {
        {
            let mut inner = self.shared.inner.lock().unwrap();
            let Some(index) = inner.entries.iter().position(|e| e.id == id) else {
                return;
            };
            let entry = &mut inner.entries[index];
            entry.stop_seeding();
            if let Some(task) = &entry.task {
                // The task still owns the files; `finished` completes the removal.
                entry.removed = true;
                entry.status = Status::Paused;
                task.cancel.cancel();
            } else {
                inner.delete(index);
            }
        }
        self.shared.schedule();
    }

    /// Snapshot of every download, oldest first.
    pub fn list(&self) -> Vec<DownloadInfo> {
        let mut inner = self.shared.inner.lock().unwrap();
        inner
            .entries
            .iter_mut()
            .filter(|entry| !entry.removed)
            .map(|entry| {
                entry.sync_with_task();
                if entry
                    .seeding
                    .as_ref()
                    .is_some_and(|s| !s.progress.is_seeding())
                {
                    entry.seeding = None;
                }
                let speed = match entry.status {
                    Status::Running => entry.speed.update(entry.downloaded),
                    _ => {
                        entry.speed = SpeedMeter::default();
                        0
                    }
                };
                DownloadInfo {
                    id: entry.id,
                    url: entry.request.url.clone(),
                    name: entry.display_name(),
                    dir: entry.request.dir.clone(),
                    status: entry.status,
                    downloaded: entry.downloaded,
                    total: entry.total,
                    speed,
                    upload_speed: match (&entry.task, &entry.seeding, entry.status) {
                        (Some(task), _, Status::Running) => task.progress.upload_speed(),
                        (_, Some(seeding), _) => seeding.progress.upload_speed(),
                        _ => 0,
                    },
                    seeding: entry.seeding.is_some(),
                    queue: entry.request.queue,
                    error: entry.error.clone(),
                    path: entry.path.clone(),
                    mirrors: entry.request.mirrors.clone(),
                    sources: match &entry.task {
                        Some(task) => task.progress.sources(),
                        None => Vec::new(),
                    },
                }
            })
            .collect()
    }

    pub fn settings(&self) -> Settings {
        self.shared.inner.lock().unwrap().settings.clone()
    }

    /// The speed limit applies at once; the other settings apply to the next
    /// downloads that start.
    pub fn set_settings(&self, settings: Settings) {
        {
            let mut inner = self.shared.inner.lock().unwrap();
            self.shared.limiter.set_rate(settings.speed_limit);
            // Downloads already running keep the connection settings they have.
            if settings.proxy != inner.settings.proxy
                && let Ok(client) = engine::client_with_proxy(&settings.proxy)
            {
                *self.shared.client.lock().unwrap() = client;
            }
            let json = serde_json::to_string(&settings).expect("settings serialise");
            report(inner.db.execute(
                "INSERT INTO settings (key, value) VALUES ('settings', ?1)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                params![json],
            ));
            inner.settings = settings;
            // Downloads of a queue that is gone wait in the main one.
            for index in 0..inner.entries.len() {
                let queue = inner.entries[index].request.queue;
                if inner.settings.queue_of(queue) != queue {
                    inner.entries[index].request.queue = 0;
                    let id = inner.entries[index].id;
                    report(
                        inner
                            .db
                            .execute("UPDATE downloads SET queue = 0 WHERE id = ?1", params![id]),
                    );
                }
            }
            inner.refresh_windows();
        }
        self.shared.schedule();
    }

    /// Stops every running download, saving its progress, and waits for them
    /// to wind down. They start again the next time the queue is opened.
    pub async fn shutdown(&self) {
        {
            let mut inner = self.shared.inner.lock().unwrap();
            inner.stopped = true;
            for entry in &mut inner.entries {
                if let Some(task) = &entry.task {
                    task.cancel.cancel();
                }
                entry.stop_seeding();
            }
        }
        let busy = || {
            let inner = self.shared.inner.lock().unwrap();
            inner.entries.iter().any(|entry| {
                let sharing = entry.seeding.as_ref();
                entry.task.is_some() || sharing.is_some_and(|s| s.progress.is_seeding())
            })
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while busy() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// The queue must keep working when a bookkeeping write fails, so such
/// failures are reported rather than propagated.
fn report<T>(result: rusqlite::Result<T>) {
    if let Err(error) = result {
        eprintln!("download queue: database write failed: {error}");
    }
}

impl Entry {
    fn stop_seeding(&mut self) {
        if let Some(seeding) = &self.seeding {
            seeding.cancel.cancel();
        }
    }

    fn sync_with_task(&mut self) {
        // Until the task has settled on a file it has nothing to report, and
        // the figures saved from the previous run are the ones to show.
        if let Some(task) = &self.task
            && let Some(path) = task.progress.path()
        {
            self.downloaded = task.progress.downloaded();
            self.total = task.progress.total().or(self.total);
            self.path = Some(path);
        }
    }

    fn display_name(&self) -> String {
        let from_path = self.path.as_deref().and_then(Path::file_name);
        if let Some(name) = from_path {
            return name.to_string_lossy().into_owned();
        }
        if let Some(name) = &self.request.file_name {
            return name.clone();
        }
        if crate::torrent::is_magnet(&self.request.url) {
            let name = crate::torrent::magnet_name(&self.request.url);
            return name.unwrap_or_else(|| "magnet".to_owned());
        }
        let url = self
            .request
            .url
            .split(['?', '#'])
            .next()
            .unwrap_or_default();
        match url.trim_end_matches('/').rsplit('/').next() {
            Some(last) if !last.is_empty() && !last.contains(':') => last.to_owned(),
            _ => self.request.url.clone(),
        }
    }
}

impl Inner {
    fn persist(&self, entry: &Entry) {
        report(self.db.execute(
            "UPDATE downloads SET status = ?2, downloaded = ?3, total = ?4, error = ?5, path = ?6,
                    mirrors = ?7
             WHERE id = ?1",
            params![
                entry.id,
                entry.status.as_str(),
                entry.downloaded as i64,
                entry.total.map(|n| n as i64),
                entry.error,
                entry.path.as_deref().map(path_text),
                mirrors_text(&entry.request.mirrors),
            ],
        ));
    }

    /// Works out which queues their schedule closes at this time of day, and
    /// sends the running downloads of those back to waiting. Until the time
    /// is known, a queue with a schedule stays closed.
    fn refresh_windows(&mut self) {
        let minute = self.minute;
        let is_closed = |schedule: Option<Schedule>| {
            schedule.is_some_and(|s| minute.is_none_or(|minute| !s.contains(minute)))
        };
        let mut closed = HashSet::new();
        if is_closed(self.settings.schedule) {
            closed.insert(0);
        }
        closed.extend(
            self.settings
                .queues
                .iter()
                .filter(|queue| is_closed(queue.schedule))
                .map(|queue| queue.id),
        );
        for index in 0..self.entries.len() {
            let entry = &mut self.entries[index];
            let queue = self.settings.queue_of(entry.request.queue);
            // Only when the window has just closed: a download moved into a
            // closed queue while running is left to finish.
            if entry.status == Status::Running
                && closed.contains(&queue)
                && !self.closed.contains(&queue)
            {
                entry.status = Status::Queued;
                if let Some(task) = &entry.task {
                    task.cancel.cancel();
                }
                self.persist(&self.entries[index]);
            }
        }
        self.closed = closed;
    }

    /// Forgets the entry at `index`, along with any partial data it left.
    fn delete(&mut self, index: usize) {
        let entry = self.entries.remove(index);
        if entry.status != Status::Completed
            && let Some(path) = &entry.path
        {
            engine::remove_partial(path);
        }
        report(
            self.db
                .execute("DELETE FROM downloads WHERE id = ?1", params![entry.id]),
        );
    }
}

impl Shared {
    fn with_entry(&self, id: i64, change: impl FnOnce(&mut Entry)) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(index) = inner.entries.iter().position(|e| e.id == id) {
            change(&mut inner.entries[index]);
            inner.persist(&inner.entries[index]);
        }
    }

    /// Starts queued downloads, oldest first, while slots are free.
    fn schedule(self: &Arc<Self>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.stopped {
            return;
        }
        loop {
            let mut running: HashMap<u32, usize> = HashMap::new();
            for entry in inner.entries.iter().filter(|e| e.status == Status::Running) {
                *running
                    .entry(inner.settings.queue_of(entry.request.queue))
                    .or_default() += 1;
            }
            // The oldest waiting download whose queue is open and has room.
            // An entry whose previous task is still winding down has to wait
            // for it: both would otherwise fight over the same partial file.
            let Some(index) = inner.entries.iter().position(|e| {
                let queue = inner.settings.queue_of(e.request.queue);
                e.status == Status::Queued
                    && e.task.is_none()
                    && !inner.closed.contains(&queue)
                    && running.get(&queue).copied().unwrap_or(0)
                        < inner.settings.queue_limits(queue).0
            }) else {
                break;
            };

            let progress = Arc::new(Progress::default());
            let cancel = CancellationToken::new();
            let connections = inner.settings.connections;
            let announced_mirrors = inner.settings.mirrors;
            let proxy = inner.settings.proxy.clone();
            let upload_limit = inner.settings.upload_limit;
            let incoming = inner.settings.torrent_incoming;
            let port = inner.settings.torrent_port;
            let seed = inner.settings.seed.then(|| engine::Seed {
                ratio_percent: inner.settings.seed_ratio,
                stop: CancellationToken::new(),
            });
            let entry = &mut inner.entries[index];
            entry.status = Status::Running;
            entry.error = None;
            entry.task = Some(Task {
                progress: progress.clone(),
                cancel: cancel.clone(),
            });

            let mut opts = DownloadOptions::new(&entry.request.url, &entry.request.dir);
            opts.file_name = entry.request.file_name.clone();
            opts.headers = entry.request.headers.clone();
            opts.sha256 = entry.request.sha256.clone();
            opts.mirrors = entry.request.mirrors.clone();
            opts.announced_mirrors = announced_mirrors;
            opts.known_name = entry
                .path
                .as_deref()
                .and_then(Path::file_name)
                .map(|name| name.to_string_lossy().into_owned());
            opts.connections = connections;
            opts.limiter = Some(self.limiter.clone());
            opts.proxy = proxy;
            opts.only_files = entry.request.only_files.clone();
            opts.upload_limit = upload_limit;
            // On every address of the machine.
            opts.torrent_listen = incoming.then(|| (std::net::Ipv6Addr::UNSPECIFIED, port).into());
            opts.seed = seed.clone();

            let id = entry.id;
            inner.persist(&inner.entries[index]);
            let shared = self.clone();
            self.handle.spawn(async move {
                let client = shared.client.lock().unwrap().clone();
                let result = engine::download(&client, &opts, progress.clone(), cancel).await;
                // Only a torrent goes on being shared, and only when asked.
                let seeding = seed.filter(|_| progress.is_seeding()).map(|seed| Task {
                    progress,
                    cancel: seed.stop,
                });
                shared.finished(id, result, seeding);
            });
        }
    }

    fn finished(self: &Arc<Self>, id: i64, result: Result<PathBuf>, seeding: Option<Task>) {
        {
            let mut inner = self.inner.lock().unwrap();
            let Some(index) = inner.entries.iter().position(|e| e.id == id) else {
                if let Some(seeding) = seeding {
                    seeding.cancel.cancel();
                }
                return;
            };
            let on_complete = inner.settings.on_complete.clone();
            let entry = &mut inner.entries[index];
            entry.sync_with_task();
            // Mirrors that proved right are worth remembering: they can finish
            // the download should its own server disappear.
            if let Some(task) = &entry.task
                && result.is_err()
            {
                for source in task.progress.sources() {
                    let known = entry.request.mirrors.contains(&source.url);
                    let proven = source.state == SourceState::Usable && source.downloaded > 0;
                    if !source.origin && !known && proven {
                        entry.request.mirrors.push(source.url);
                    }
                }
            }
            entry.task = None;
            entry.seeding = seeding;
            // Removed, or the app is closing, while the download was ending.
            if entry.removed || inner.stopped {
                inner.entries[index].stop_seeding();
            }
            let entry = &mut inner.entries[index];
            match result {
                Ok(path) => {
                    entry.status = Status::Completed;
                    // The file is there whatever becomes of the command.
                    entry.error = crate::command::run(&on_complete, &path)
                        .err()
                        .map(|e| format!("downloaded, but the command could not be started: {e}"));
                    entry.path = Some(path);
                }
                // Paused, removed or shutting down: the status already says which.
                Err(Error::Cancelled) => {}
                // Only a download nobody stopped in the meantime has failed.
                Err(error) if entry.status == Status::Running => {
                    entry.status = Status::Failed;
                    entry.error = Some(error.to_string());
                }
                Err(_) => {}
            }
            // Interrupted by a shutdown: back in the queue for the next launch.
            if entry.status == Status::Running {
                entry.status = Status::Queued;
            }
            if entry.removed {
                inner.delete(index);
            } else {
                inner.persist(&inner.entries[index]);
            }
        }
        self.schedule();
    }
}
