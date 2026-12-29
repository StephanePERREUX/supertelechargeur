// No console window behind the app on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod i18n;
mod icons;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use dm_core::{
    APP_NAME, CancellationToken, DownloadInfo, DownloadOptions, FileKind, GrabOptions,
    GrabProgress, GrabbedFile, Manager, NewDownload, Queue, Schedule, Settings, Status,
    Tool as Program, TorrentFile,
};
use iced::widget::{
    button, center, checkbox, column, container, mouse_area, opaque, pick_list, responsive, row,
    rule, scrollable, space, stack, svg, text, text_input,
};
use iced::{Center, Color, Element, Fill, Padding, Subscription, Task, Theme};

use i18n::{Language, Text};

const REFRESH: Duration = Duration::from_millis(500);
const CONCURRENT_CHOICES: [usize; 7] = [1, 2, 3, 4, 5, 6, 8];
const CONNECTION_CHOICES: [usize; 6] = [1, 2, 4, 8, 16, 32];

// The open menu is drawn over the page, so its position is computed from
// these rather than measured.
const MENU_BAR_HEIGHT: f32 = 28.0;
const MENU_WIDTH: f32 = 270.0;

const SIZE_WIDTH: f32 = 90.0;
const STATUS_WIDTH: f32 = 110.0;
const TIME_WIDTH: f32 = 120.0;
const RATE_WIDTH: f32 = 110.0;
const URL_WIDTH: f32 = 220.0;

/// Setting key for the text under the toolbar icons.
const TOOL_LABELS: &str = "tool.labels";
/// Dropped files larger than this are not searched for links.
const MAX_DROPPED_FILE: u64 = 1024 * 1024;

const GRAB_DEPTHS: [u32; 6] = [0, 1, 2, 3, 4, 5];

/// A queue as offered in a list of choices; 0 is the main one.
#[derive(Debug, Clone, PartialEq, Eq)]
struct QueueChoice {
    id: u32,
    name: String,
}

impl std::fmt::Display for QueueChoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.name)
    }
}

/// The site grabber's dialog: what was asked, and how far it has got.
#[derive(Default)]
struct Grabber {
    url: String,
    depth: u32,
    filter: String,
    /// Set while the site is being explored.
    running: Option<(Arc<GrabProgress>, CancellationToken)>,
    /// The files found, each with whether it is ticked.
    found: Option<Vec<(GrabbedFile, bool)>>,
}

/// A column of the table, after the name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Column {
    Size,
    Status,
    TimeLeft,
    Rate,
    Upload,
    Url,
}

impl Column {
    const ALL: [Column; 6] = [
        Column::Size,
        Column::Status,
        Column::TimeLeft,
        Column::Rate,
        Column::Upload,
        Column::Url,
    ];

    fn key(self) -> &'static str {
        match self {
            Column::Size => "col.size",
            Column::Status => "col.status",
            Column::TimeLeft => "col.time",
            Column::Rate => "col.rate",
            Column::Upload => "col.upload",
            Column::Url => "col.url",
        }
    }

    fn label(self, t: &Text) -> &'static str {
        match self {
            Column::Size => t.col_size,
            Column::Status => t.col_status,
            Column::TimeLeft => t.col_time_left,
            Column::Rate => t.col_rate,
            Column::Upload => t.col_upload,
            Column::Url => t.col_url,
        }
    }

    fn width(self) -> f32 {
        match self {
            Column::Size => SIZE_WIDTH,
            Column::Status => STATUS_WIDTH,
            Column::TimeLeft => TIME_WIDTH,
            Column::Rate | Column::Upload => RATE_WIDTH,
            Column::Url => URL_WIDTH,
        }
    }

    fn cell(self, item: &DownloadInfo, t: &Text) -> String {
        match self {
            Column::Size => item
                .total
                .map(|total| format_bytes(total, &t.units))
                .unwrap_or_default(),
            Column::Status => status_cell(item, t),
            Column::TimeLeft => time_left_cell(item),
            Column::Rate => rate_cell(item, t),
            Column::Upload if item.upload_speed > 0 => {
                format!("{}/s", format_bytes(item.upload_speed, &t.units))
            }
            Column::Upload => String::new(),
            Column::Url => item.url.clone(),
        }
    }
}

/// A button of the toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tool {
    AddUrl,
    Resume,
    Stop,
    StopAll,
    Delete,
    DeleteCompleted,
    Options,
}

impl Tool {
    const ALL: [Tool; 7] = [
        Tool::AddUrl,
        Tool::Resume,
        Tool::Stop,
        Tool::StopAll,
        Tool::Delete,
        Tool::DeleteCompleted,
        Tool::Options,
    ];

    fn key(self) -> &'static str {
        match self {
            Tool::AddUrl => "tool.add",
            Tool::Resume => "tool.resume",
            Tool::Stop => "tool.stop",
            Tool::StopAll => "tool.stop_all",
            Tool::Delete => "tool.delete",
            Tool::DeleteCompleted => "tool.delete_completed",
            Tool::Options => "tool.options",
        }
    }

    fn label(self, t: &Text) -> &'static str {
        match self {
            Tool::AddUrl => t.add_url,
            Tool::Resume => t.resume,
            Tool::Stop => t.stop,
            Tool::StopAll => t.stop_all,
            Tool::Delete => t.delete,
            Tool::DeleteCompleted => t.delete_completed_short,
            Tool::Options => t.options,
        }
    }

    fn icon(self) -> svg::Handle {
        match self {
            Tool::AddUrl => icons::add(),
            Tool::Resume => icons::resume(),
            Tool::Stop => icons::stop(),
            Tool::StopAll => icons::stop_all(),
            Tool::Delete => icons::delete(),
            Tool::DeleteCompleted => icons::delete_completed(),
            Tool::Options => icons::options(),
        }
    }

    fn action(self) -> Action {
        match self {
            Tool::AddUrl => Action::AddUrl,
            Tool::Resume => Action::Resume,
            Tool::Stop => Action::Stop,
            Tool::StopAll => Action::StopAll,
            Tool::Delete => Action::Delete,
            Tool::DeleteCompleted => Action::DeleteCompleted,
            Tool::Options => Action::Options,
        }
    }
}

/// Whether an interface element shows unless the user said otherwise.
fn shown_by_default(key: &str) -> bool {
    key != Column::Url.key()
}

/// The links found in the text of a dropped file: an Internet shortcut
/// (.url, .webloc, .desktop) or a plain list of addresses.
fn links_in(content: &str) -> Vec<String> {
    let mut links: Vec<String> = Vec::new();
    let mut rest = content;
    while let Some(start) = ["http://", "https://", "ftp://"]
        .iter()
        .filter_map(|scheme| rest.find(scheme))
        .min()
    {
        let tail = &rest[start..];
        let end = tail
            .find(|c: char| c.is_whitespace() || c.is_control() || "\"'<>".contains(c))
            .unwrap_or(tail.len());
        // Shortcuts written as XML escape the ampersands of an address.
        let link = tail[..end].replace("&amp;", "&");
        if is_link(&link) && !link.ends_with("://") && !links.contains(&link) {
            links.push(link);
        }
        rest = &tail[end.max(1)..];
    }
    links
}

fn main() {
    if let Err(error) = run() {
        // A windowed release build has no console to print to.
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title(APP_NAME)
            .set_description(format!("{APP_NAME} could not start: {error}"))
            .show();
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Downloads run on this runtime, independently of the interface.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    // Two instances would both run the same queue, so the second one bows
    // out. The browser bridge relies on this: it launches the app blindly.
    let data_dir = dm_core::data_dir();
    std::fs::create_dir_all(&data_dir)?;
    let lock = std::fs::File::create(data_dir.join("instance.lock"))?;
    if lock.try_lock().is_err() {
        return Ok(());
    }

    let manager = Manager::open(
        &dm_core::database_path(),
        runtime.handle().clone(),
        Settings::with_dir(dm_core::default_download_dir()),
    )?;

    let boot = {
        let manager = manager.clone();
        move || {
            let app = App::new(manager.clone());
            let task = match app.settings.check_updates {
                true => check_for_update(false),
                false => Task::none(),
            };
            (app, task)
        }
    };
    let outcome = iced::application(boot, App::update, App::view)
        .title(APP_NAME)
        .subscription(App::subscription)
        .theme(App::theme)
        .window(iced::window::Settings {
            size: iced::Size::new(1010.0, 690.0),
            icon: iced::window::icon::from_rgba(include_bytes!("icon64.rgba").to_vec(), 64, 64)
                .ok(),
            ..iced::window::Settings::default()
        })
        .run();

    // Save progress before leaving; unfinished downloads restart next launch.
    runtime.block_on(manager.shutdown());
    Ok(outcome?)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Menu {
    Tasks,
    File,
    Downloads,
    View,
    Help,
}

impl Menu {
    const ALL: [Menu; 5] = [
        Menu::Tasks,
        Menu::File,
        Menu::Downloads,
        Menu::View,
        Menu::Help,
    ];

    /// A width the title is given, generous enough for its text, so that the
    /// position of each menu is known without measuring anything.
    fn title_width(self, t: &Text) -> f32 {
        22.0 + 7.2 * self.title(t).chars().count() as f32
    }

    fn title(self, t: &Text) -> &'static str {
        match self {
            Menu::Tasks => t.menu_tasks,
            Menu::File => t.menu_file,
            Menu::Downloads => t.menu_downloads,
            Menu::View => t.menu_view,
            Menu::Help => t.menu_help,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    All,
    Compressed,
    Documents,
    Music,
    Programs,
    Video,
    Unfinished,
    Finished,
}

impl Category {
    /// In display order, with whether the entry is nested under "All".
    const TREE: [(Category, bool); 8] = [
        (Category::All, false),
        (Category::Compressed, true),
        (Category::Documents, true),
        (Category::Music, true),
        (Category::Programs, true),
        (Category::Video, true),
        (Category::Unfinished, false),
        (Category::Finished, false),
    ];

    fn label(self, t: &Text) -> &'static str {
        match self {
            Category::All => t.cat_all,
            Category::Compressed => t.cat_compressed,
            Category::Documents => t.cat_documents,
            Category::Music => t.cat_music,
            Category::Programs => t.cat_programs,
            Category::Video => t.cat_video,
            Category::Unfinished => t.cat_unfinished,
            Category::Finished => t.cat_finished,
        }
    }

    fn kind(self) -> Option<FileKind> {
        match self {
            Category::Compressed => Some(FileKind::Compressed),
            Category::Documents => Some(FileKind::Documents),
            Category::Music => Some(FileKind::Music),
            Category::Programs => Some(FileKind::Programs),
            Category::Video => Some(FileKind::Video),
            Category::All | Category::Unfinished | Category::Finished => None,
        }
    }

    fn contains(self, item: &DownloadInfo) -> bool {
        match self {
            Category::All => true,
            Category::Unfinished => item.status != Status::Completed,
            Category::Finished => item.status == Status::Completed,
            by_type => FileKind::of(&item.name) == by_type.kind(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    Added,
    Name,
    Size,
    Status,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dialog {
    Add,
    Options,
    About,
    /// A video needs a program that is not there: offer to install it.
    MissingTool(Program),
    Customize,
    Grab,
    Queues,
    Browsers,
    Update,
    /// An archive has just finished: offer to unpack it.
    Extract,
    /// The details of the selected download.
    Properties,
}

/// Where the search for a newer version stands.
#[derive(Debug, Clone)]
enum UpdateState {
    Unknown,
    Checking,
    UpToDate,
    Available(dm_core::Update),
    /// The installer is on its way.
    Downloading(dm_core::Update, Arc<dm_core::Progress>),
    Failed(String),
}

/// What a menu entry or a toolbar button does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    AddUrl,
    Exit,
    Resume,
    Stop,
    Delete,
    OpenFolder,
    /// Unpack the selected archive.
    Extract,
    ResumeAll,
    StopAll,
    DeleteCompleted,
    Options,
    ToggleCategories,
    Sort(Sort),
    Customize,
    Grab,
    Queues,
    /// Move the selected download to that queue.
    MoveTo(u32),
    Browsers,
    CheckUpdates,
    About,
    Properties,
}

#[derive(Debug, Clone)]
enum Message {
    Tick,
    /// Open that menu, or close it if it is the open one.
    ToggleMenu(Menu),
    CloseMenu,
    /// The mouse moved: where, in the window.
    Cursor(iced::Point),
    /// Right click on that download: open its menu at the pointer.
    ContextMenu(i64),
    Do(Action),
    Select(i64),
    Filter(Category),
    UrlChanged(String),
    Sha256Changed(String),
    SubmitAdd,
    CloseDialog,
    MaxConcurrent(usize),
    Connections(usize),
    LimitChanged(String),
    LanguagePicked(Language),
    Browse,
    FolderPicked(Option<PathBuf>),
    ClipboardRead(Option<String>),
    UserChanged(String),
    PasswordChanged(String),
    DarkToggled(bool),
    SortToggled(bool),
    ScheduleToggled(bool),
    ScheduleStart(Hour),
    ScheduleStop(Hour),
    ProxyChanged(String),
    CommandChanged(String),
    /// Show or hide a column or a toolbar element.
    Show(&'static str, bool),
    FileDropped(PathBuf),
    GrabUrlChanged(String),
    GrabDepth(u32),
    GrabFilterChanged(String),
    GrabStart,
    GrabFinished(Result<Vec<GrabbedFile>, String>),
    GrabTick(usize, bool),
    GrabTickAll(bool),
    GrabDownload,
    InstallTool(Program),
    ToolInstalled(Program, bool),
    FilterQueue(Option<u32>),
    QueueAdd,
    QueueRemove(u32),
    QueueName(u32, String),
    QueueConcurrent(u32, usize),
    QueueSchedule(u32, bool),
    QueueStart(u32, Hour),
    QueueStop(u32, Hour),
    AddQueuePicked(QueueChoice),
    BrowseAdd,
    AddFolderPicked(Option<PathBuf>),
    ListContents,
    ContentsListed(Result<Vec<TorrentFile>, String>),
    ContentTick(usize, bool),
    UploadLimitChanged(String),
    ConnectBrowsers,
    OpenExtensionFolder,
    IncomingToggled(bool),
    SeedToggled(bool),
    OfferExtractToggled(bool),
    /// Unpack the archive of that download.
    Extract(i64),
    Extracted(Result<PathBuf, String>),
    /// Select the download that already has the address being added.
    ShowDuplicate,
    OpenDuplicate,
    TorrentPortChanged(String),
    UpdatesToggled(bool),
    /// The answer, and whether somebody asked (rather than the app on starting).
    UpdateChecked(Result<Option<dm_core::Update>, String>, bool),
    InstallUpdate,
    UpdateDownloaded(Result<PathBuf, String>),
    OpenUpdatePage,
    SeedRatioChanged(String),
    MirrorChanged(String),
    /// Add the address typed to the sources of the selected download.
    MirrorAdd,
    MirrorUse(String),
    MirrorRemove(String),
    /// Look on the web for copies of the selected download.
    FindCopies,
    CopiesFound(i64, Result<Vec<String>, String>),
    MirrorsToggled(bool),
    SearchChanged(String),
}

/// An hour of the day, as offered by the schedule pickers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hour(u8);

impl Hour {
    const ALL: [Hour; 24] = {
        let mut hours = [Hour(0); 24];
        let mut hour = 0;
        while hour < 24 {
            hours[hour] = Hour(hour as u8);
            hour += 1;
        }
        hours
    };

    fn of(minute: u16) -> Self {
        Hour((minute / 60 % 24) as u8)
    }

    fn minutes(self) -> u16 {
        self.0 as u16 * 60
    }
}

impl std::fmt::Display for Hour {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:02}:00", self.0)
    }
}

/// The bridge the browsers talk to, which ships next to this program.
fn bridge_program() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    let bridge = me.with_file_name(format!(
        "supertelechargeur-host{}",
        std::env::consts::EXE_SUFFIX
    ));
    bridge.exists().then_some(bridge)
}

/// The browser extension: next to the program once installed, at the root
/// of the source tree when run from a build.
fn extension_folder() -> Option<PathBuf> {
    let me = std::env::current_exe().ok()?;
    me.ancestors()
        .skip(1)
        .take(3)
        .map(|folder| folder.join("extension"))
        .find(|folder| folder.join("manifest.json").exists())
}

/// Has the bridge register itself with the browsers of this user.
fn connect_browsers(bridge: &std::path::Path) -> Result<(), String> {
    let mut command = std::process::Command::new(bridge);
    command.arg("install");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().map_err(|error| error.to_string())?;
    match output.status.success() {
        true => Ok(()),
        false => Err(String::from_utf8_lossy(&output.stderr).trim().to_owned()),
    }
}

/// The positions of the ticked files of a torrent; `None` when there is no
/// list or everything is ticked, which both mean "all of it".
fn chosen_files(contents: Option<&[(TorrentFile, bool)]>) -> Option<Vec<usize>> {
    let contents = contents?;
    let chosen: Vec<usize> = contents
        .iter()
        .enumerate()
        .filter(|(_, (_, ticked))| *ticked)
        .map(|(index, _)| index)
        .collect();
    (chosen.len() != contents.len()).then_some(chosen)
}

/// The program a download failed for want of.
fn missing_tool(item: &DownloadInfo) -> Option<Program> {
    let failed = item.status == Status::Failed;
    let error = item.error.as_deref().filter(|_| failed)?;
    Program::missing_in(error)
}

/// Local time of day in minutes since midnight.
fn local_minute() -> u16 {
    use chrono::Timelike;
    let now = chrono::Local::now();
    (now.hour() * 60 + now.minute()) as u16
}

fn is_link(text: &str) -> bool {
    [
        "http://", "https://", "ftp://", "ftps://", "ftpes://", "magnet:?",
    ]
    .iter()
    .any(|scheme| text.starts_with(scheme))
        && !text.contains(char::is_whitespace)
}

fn is_web_link(text: &str) -> bool {
    is_link(text) && text.starts_with("http")
}

/// The search engine, as people know it.
fn search_host(search: &str) -> String {
    let address = match search.trim() {
        "" => dm_core::DEFAULT_SEARCH,
        other => other,
    };
    let host = address.split("://").nth(1).unwrap_or(address);
    let host = host.split(['/', '?']).next().unwrap_or(host);
    host.trim_start_matches("html.").to_owned()
}

/// What a source has given, or why it is not used.
fn source_state(source: &dm_core::SourceInfo, t: &Text) -> String {
    match source.state {
        dm_core::SourceState::Usable => {
            let bytes = format_bytes(source.downloaded, &t.units);
            format!("{bytes} ({}×)", source.connections)
        }
        dm_core::SourceState::Failed => t.source_failed.to_owned(),
        dm_core::SourceState::Different => t.source_different.to_owned(),
    }
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::new();
    for chunk in bytes.chunks(3) {
        let group = chunk.iter().enumerate().fold(0u32, |group, (i, byte)| {
            group | (*byte as u32) << (16 - 8 * i)
        });
        for position in 0..4 {
            if position <= chunk.len() {
                encoded.push(ALPHABET[(group >> (18 - 6 * position) & 63) as usize] as char);
            } else {
                encoded.push('=');
            }
        }
    }
    encoded
}

struct App {
    manager: Manager,
    items: Vec<DownloadInfo>,
    settings: Settings,
    language: Language,
    selected: Option<i64>,
    category: Category,
    sort: Sort,
    show_categories: bool,
    menu: Option<Menu>,
    /// Where the right-click menu of the selected download is open.
    context: Option<iced::Point>,
    cursor: iced::Point,
    dialog: Option<Dialog>,
    url: String,
    sha256: String,
    user: String,
    password: String,
    /// The offer to install a program is made once per session for each.
    tools_offered: Vec<Program>,
    installing: bool,
    grabber: Grabber,
    /// Only show the downloads of this queue.
    queue_filter: Option<u32>,
    /// For the download being added: its folder (the usual one if unset),
    /// its queue, and for a torrent its files with whether each is wanted.
    add_dir: Option<PathBuf>,
    add_queue: u32,
    contents: Option<Vec<(TorrentFile, bool)>>,
    listing: Option<CancellationToken>,
    /// BitTorrent upload limit as typed, in KB/s.
    upload_limit: String,
    seed_ratio: String,
    /// Downloads already seen finished, so that each is offered once.
    finished: std::collections::HashSet<i64>,
    /// The finished archive being offered for unpacking.
    offered: Option<i64>,
    extracting: bool,
    /// Good news from the last command, for the status bar.
    notice: Option<String>,
    /// The download found to have the address being added; adding again
    /// goes ahead.
    duplicate: Option<i64>,
    torrent_port: String,
    /// Another address for the selected download, as typed.
    mirror: String,
    /// The search for copies under way, and what the last one found.
    searching: Option<CancellationToken>,
    copies: Option<Result<Vec<String>, String>>,
    /// Whether connecting the browsers worked, once tried.
    browsers: Option<Result<(), String>>,
    update: UpdateState,
    /// Local time of day at the last refresh, in minutes.
    minute: u16,
    /// Speed limit as typed, in KB/s; empty means unlimited.
    limit: String,
    error: Option<String>,
}

impl App {
    fn new(manager: Manager) -> Self {
        let settings = manager.settings();
        let settings_upload = settings.upload_limit;
        let seed_ratio = settings.seed_ratio.to_string();
        let torrent_port = match settings.torrent_port {
            0 => String::new(),
            port => port.to_string(),
        };
        let limit = match settings.speed_limit {
            0 => String::new(),
            bytes => (bytes / 1024).max(1).to_string(),
        };
        let manager_items = manager.list();
        Self {
            items: manager_items.clone(),
            language: Language::resolve(&settings.language),
            manager,
            settings,
            selected: None,
            category: Category::All,
            sort: Sort::Added,
            show_categories: true,
            menu: None,
            context: None,
            cursor: iced::Point::ORIGIN,
            dialog: None,
            url: String::new(),
            sha256: String::new(),
            user: String::new(),
            password: String::new(),
            tools_offered: Vec::new(),
            installing: false,
            grabber: Grabber {
                depth: 1,
                ..Grabber::default()
            },
            mirror: String::new(),
            searching: None,
            copies: None,
            browsers: None,
            update: UpdateState::Unknown,
            queue_filter: None,
            add_dir: None,
            add_queue: 0,
            contents: None,
            listing: None,
            seed_ratio,
            finished: finished_ids(&manager_items),
            offered: None,
            extracting: false,
            notice: None,
            duplicate: None,
            torrent_port,
            upload_limit: match settings_upload {
                0 => String::new(),
                bytes => (bytes / 1024).max(1).to_string(),
            },
            minute: local_minute(),
            limit,
            error: None,
        }
    }

    fn theme(&self) -> Theme {
        if self.settings.dark {
            Theme::Dark
        } else {
            Theme::Light
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let dropped = iced::event::listen_with(|event, _, _| match event {
            iced::Event::Window(iced::window::Event::FileDropped(path)) => {
                Some(Message::FileDropped(path))
            }
            _ => None,
        });
        Subscription::batch([iced::time::every(REFRESH).map(|_| Message::Tick), dropped])
    }

    fn shown(&self, key: &str) -> bool {
        shown_by_default(key) != self.settings.toggled.iter().any(|toggled| toggled == key)
    }

    /// A file was dropped on the window: download the links it holds. One
    /// link goes through the usual dialog, several are queued at once.
    fn dropped(&mut self, path: &std::path::Path) {
        let t = self.language.text();
        // A torrent file is a download in itself: offer it in the dialog,
        // where its content, folder and queue can be chosen.
        if let Some(url) = dm_core::local_torrent_url(path) {
            self.url = url;
            self.contents = None;
            self.error = None;
            self.dialog = Some(Dialog::Add);
            return;
        }
        let small =
            std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_DROPPED_FILE);
        let content = small.then(|| std::fs::read(path).ok()).flatten();
        let links = links_in(&String::from_utf8_lossy(&content.unwrap_or_default()));
        self.error = None;
        match links.as_slice() {
            [] => self.error = Some(t.no_link_in_file.into()),
            [link] => {
                self.url = link.clone();
                self.dialog = Some(Dialog::Add);
            }
            links => {
                for link in links {
                    let request = NewDownload {
                        url: link.clone(),
                        dir: self.settings.download_dir.clone(),
                        ..NewDownload::default()
                    };
                    match self.manager.add(request) {
                        Ok(id) => self.selected = Some(id),
                        Err(error) => self.error = Some(format!("{}: {error}", t.cannot_add)),
                    }
                }
            }
        }
    }

    /// The main queue, then the named ones.
    fn queue_choices(&self, t: &Text) -> Vec<QueueChoice> {
        let main = QueueChoice {
            id: 0,
            name: t.queue_main.to_owned(),
        };
        let named = self.settings.queues.iter().map(|queue| QueueChoice {
            id: queue.id,
            name: queue.name.clone(),
        });
        std::iter::once(main).chain(named).collect()
    }

    /// Changes the limits of a queue, the main one included, and saves.
    fn edit_queue(&mut self, id: u32, change: impl FnOnce(&mut usize, &mut Option<Schedule>)) {
        match self.settings.queues.iter_mut().find(|queue| queue.id == id) {
            Some(queue) => change(&mut queue.max_concurrent, &mut queue.schedule),
            None if id == 0 => {
                change(
                    &mut self.settings.max_concurrent,
                    &mut self.settings.schedule,
                );
            }
            None => return,
        }
        self.manager.set_settings(self.settings.clone());
    }

    fn selected_item(&self) -> Option<&DownloadInfo> {
        self.items
            .iter()
            .find(|item| Some(item.id) == self.selected)
    }

    /// Whether `action` can do anything right now; the rest is greyed out.
    fn is_enabled(&self, action: Action) -> bool {
        let selected = self.selected_item().map(|item| item.status);
        let any = |wanted: &[Status]| self.items.iter().any(|item| wanted.contains(&item.status));
        // Stopping a finished torrent stops sharing it.
        let sharing = |item: &DownloadInfo| item.seeding;
        match action {
            Action::Resume => matches!(selected, Some(Status::Paused | Status::Failed)),
            Action::Stop => {
                matches!(selected, Some(Status::Running | Status::Queued))
                    || self.selected_item().is_some_and(sharing)
            }
            Action::Delete | Action::OpenFolder | Action::Properties | Action::MoveTo(_) => {
                selected.is_some()
            }
            Action::Extract => {
                !self.extracting && self.selected_item().is_some_and(is_finished_archive)
            }
            Action::ResumeAll => any(&[Status::Paused, Status::Failed]),
            Action::StopAll => {
                any(&[Status::Running, Status::Queued]) || self.items.iter().any(sharing)
            }
            Action::DeleteCompleted => any(&[Status::Completed]),
            _ => true,
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        // Only remembered: nothing else needs refreshing on every movement.
        if let Message::Cursor(point) = message {
            self.cursor = point;
            return Task::none();
        }
        let t = self.language.text();
        match message {
            // Downloads sent by the browser extension arrive through the database.
            Message::Tick => {
                self.minute = local_minute();
                self.manager.apply_schedule(self.minute);
                self.manager.poll_external();
            }
            Message::ToggleMenu(menu) => {
                self.context = None;
                self.menu = (self.menu != Some(menu)).then_some(menu);
            }
            Message::CloseMenu => {
                self.menu = None;
                self.context = None;
            }
            Message::ContextMenu(id) => {
                self.selected = Some(id);
                self.menu = None;
                self.context = Some(self.cursor);
            }
            Message::Do(action) => {
                self.menu = None;
                self.context = None;
                if let Some(task) = self.perform(action) {
                    return task;
                }
            }
            Message::Select(id) => self.selected = Some(id),
            Message::Filter(category) => self.category = category,
            Message::UrlChanged(url) => {
                // The files listed belong to the address that was there.
                self.contents = None;
                self.duplicate = None;
                self.url = url;
            }
            Message::FilterQueue(queue) => self.queue_filter = queue,
            Message::QueueAdd => {
                let id = self.settings.free_queue_id();
                self.settings.queues.push(Queue {
                    id,
                    name: format!("{} {id}", t.queue_default_name),
                    max_concurrent: 1,
                    schedule: None,
                });
                self.manager.set_settings(self.settings.clone());
            }
            Message::QueueRemove(id) => {
                self.settings.queues.retain(|queue| queue.id != id);
                self.manager.set_settings(self.settings.clone());
                if self.queue_filter == Some(id) {
                    self.queue_filter = None;
                }
                if self.add_queue == id {
                    self.add_queue = 0;
                }
            }
            Message::QueueName(id, name) => {
                if let Some(queue) = self.settings.queues.iter_mut().find(|q| q.id == id) {
                    queue.name = name;
                    self.manager.set_settings(self.settings.clone());
                }
            }
            Message::QueueConcurrent(id, count) => self.edit_queue(id, |limit, _| *limit = count),
            Message::QueueSchedule(id, enabled) => self.edit_queue(id, |_, schedule| {
                *schedule = enabled.then_some(Schedule {
                    start: 22 * 60,
                    stop: 6 * 60,
                });
            }),
            Message::QueueStart(id, hour) => self.edit_queue(id, |_, schedule| {
                if let Some(schedule) = schedule {
                    schedule.start = hour.minutes();
                }
            }),
            Message::QueueStop(id, hour) => self.edit_queue(id, |_, schedule| {
                if let Some(schedule) = schedule {
                    schedule.stop = hour.minutes();
                }
            }),
            Message::AddQueuePicked(choice) => self.add_queue = choice.id,
            Message::BrowseAdd => {
                let folder = self.add_dir.as_ref().unwrap_or(&self.settings.download_dir);
                let dialog = rfd::AsyncFileDialog::new()
                    .set_title(t.choose_folder)
                    .set_directory(folder);
                return Task::perform(dialog.pick_folder(), |picked| {
                    Message::AddFolderPicked(picked.map(|folder| folder.path().to_owned()))
                });
            }
            Message::AddFolderPicked(folder) => {
                if folder.is_some() {
                    self.add_dir = folder;
                }
            }
            Message::ListContents => {
                if let Ok(client) = dm_core::client_with_proxy(&self.settings.proxy) {
                    self.error = None;
                    let options =
                        DownloadOptions::new(self.url.trim(), self.settings.download_dir.clone());
                    let cancel = CancellationToken::new();
                    self.listing = Some(cancel.clone());
                    return Task::perform(
                        async move {
                            dm_core::torrent_contents(&client, &options, &cancel)
                                .await
                                .map_err(|error| error.to_string())
                        },
                        Message::ContentsListed,
                    );
                }
            }
            Message::ContentsListed(outcome) => {
                if self.listing.take().is_some() {
                    match outcome {
                        Ok(files) => {
                            self.contents =
                                Some(files.into_iter().map(|file| (file, true)).collect());
                        }
                        Err(error) => self.error = Some(error),
                    }
                }
            }
            Message::ContentTick(index, ticked) => {
                if let Some(entry) = self.contents.as_mut().and_then(|c| c.get_mut(index)) {
                    entry.1 = ticked;
                }
            }
            Message::ConnectBrowsers => {
                self.browsers = Some(match bridge_program() {
                    Some(bridge) => connect_browsers(&bridge),
                    None => Err(t.browsers_missing.to_owned()),
                });
            }
            Message::OpenExtensionFolder => {
                if let Some(folder) = extension_folder() {
                    let _ = open::that(folder);
                }
            }
            Message::UploadLimitChanged(typed) => {
                self.upload_limit = typed.chars().filter(char::is_ascii_digit).take(9).collect();
                let kilobytes: u64 = self.upload_limit.parse().unwrap_or(0);
                self.settings.upload_limit = kilobytes * 1024;
                self.manager.set_settings(self.settings.clone());
            }
            Message::Sha256Changed(sha256) => self.sha256 = sha256,
            Message::SubmitAdd => self.add(),
            Message::CloseDialog => {
                self.dialog = None;
                self.error = None;
                self.duplicate = None;
                if let Some((_, cancel)) = self.grabber.running.take() {
                    cancel.cancel();
                }
                if let Some(cancel) = self.listing.take() {
                    cancel.cancel();
                }
                self.forget_copies();
            }
            Message::MirrorChanged(typed) => {
                self.mirror = typed;
                self.error = None;
            }
            Message::MirrorAdd => {
                let url = self.mirror.trim().to_owned();
                if is_web_link(&url) {
                    self.mirror.clear();
                    self.error = None;
                    self.change_mirrors(|mirrors| mirrors.push(url));
                } else {
                    self.error = Some(t.bad_link.into());
                }
            }
            Message::MirrorUse(url) => {
                if let Some(Ok(copies)) = &mut self.copies {
                    copies.retain(|copy| *copy != url);
                }
                self.change_mirrors(|mirrors| mirrors.push(url));
            }
            Message::MirrorRemove(url) => {
                self.change_mirrors(|mirrors| mirrors.retain(|mirror| *mirror != url));
            }
            Message::FindCopies => {
                let known = self
                    .selected
                    .and_then(|id| Some((id, self.manager.description(id)?)));
                if self.searching.is_none()
                    && let Some((id, (options, target))) = known
                    && let Ok(client) = dm_core::client_with_proxy(&self.settings.proxy)
                {
                    let cancel = CancellationToken::new();
                    self.searching = Some(cancel.clone());
                    self.copies = None;
                    let search = self.settings.search_url.clone();
                    return Task::perform(
                        async move {
                            dm_core::find_copies(
                                &client,
                                &options,
                                target.as_deref(),
                                &search,
                                &cancel,
                            )
                            .await
                            .map_err(|error| error.to_string())
                        },
                        move |outcome| Message::CopiesFound(id, outcome),
                    );
                }
            }
            Message::CopiesFound(id, outcome) => {
                // An answer for a window closed since then is of no use.
                if self.selected == Some(id) && self.searching.take().is_some() {
                    self.copies = Some(outcome);
                }
            }
            Message::MirrorsToggled(on) => {
                self.settings.mirrors = on;
                self.manager.set_settings(self.settings.clone());
            }
            Message::SearchChanged(typed) => {
                self.settings.search_url = typed.trim().to_owned();
                self.manager.set_settings(self.settings.clone());
            }
            Message::GrabUrlChanged(url) => self.grabber.url = url,
            Message::GrabDepth(depth) => self.grabber.depth = depth,
            Message::GrabFilterChanged(filter) => self.grabber.filter = filter,
            Message::GrabStart => {
                let url = self.grabber.url.trim().to_owned();
                if !(url.starts_with("http://") || url.starts_with("https://")) {
                    self.error = Some(t.bad_link.into());
                } else if let Ok(client) = dm_core::client_with_proxy(&self.settings.proxy) {
                    self.error = None;
                    self.grabber.found = None;
                    let mut options = GrabOptions::new(url);
                    options.depth = self.grabber.depth;
                    options.extensions = GrabOptions::parse_extensions(&self.grabber.filter);
                    let (progress, cancel) =
                        (Arc::new(GrabProgress::default()), CancellationToken::new());
                    self.grabber.running = Some((progress.clone(), cancel.clone()));
                    return Task::perform(
                        async move {
                            dm_core::grab(&client, &options, &progress, &cancel)
                                .await
                                .map_err(|error| error.to_string())
                        },
                        Message::GrabFinished,
                    );
                }
            }
            Message::GrabFinished(outcome) => {
                // A result for a dialog closed in the meantime is of no use.
                if self.grabber.running.take().is_some() {
                    match outcome {
                        Ok(files) => {
                            self.grabber.found =
                                Some(files.into_iter().map(|file| (file, true)).collect());
                        }
                        Err(error) => self.error = Some(error),
                    }
                }
            }
            Message::GrabTick(index, ticked) => {
                if let Some(entry) = self.grabber.found.as_mut().and_then(|f| f.get_mut(index)) {
                    entry.1 = ticked;
                }
            }
            Message::GrabTickAll(ticked) => {
                for entry in self.grabber.found.iter_mut().flatten() {
                    entry.1 = ticked;
                }
            }
            Message::GrabDownload => {
                for (file, _) in self
                    .grabber
                    .found
                    .take()
                    .into_iter()
                    .flatten()
                    .filter(|f| f.1)
                {
                    let request = NewDownload {
                        url: file.url,
                        dir: self.settings.download_dir.clone(),
                        ..NewDownload::default()
                    };
                    match self.manager.add(request) {
                        Ok(id) => self.selected = Some(id),
                        Err(error) => self.error = Some(format!("{}: {error}", t.cannot_add)),
                    }
                }
                self.dialog = None;
            }
            Message::MaxConcurrent(count) => {
                self.settings.max_concurrent = count;
                self.manager.set_settings(self.settings.clone());
            }
            Message::Connections(count) => {
                self.settings.connections = count;
                self.manager.set_settings(self.settings.clone());
            }
            Message::LimitChanged(typed) => {
                // Digits only, so the field can never hold an invalid limit.
                self.limit = typed.chars().filter(char::is_ascii_digit).take(9).collect();
                let kilobytes: u64 = self.limit.parse().unwrap_or(0);
                self.settings.speed_limit = kilobytes * 1024;
                self.manager.set_settings(self.settings.clone());
            }
            Message::LanguagePicked(language) => {
                self.language = language;
                self.settings.language = language.code().to_owned();
                self.manager.set_settings(self.settings.clone());
            }
            Message::CommandChanged(command) => {
                self.settings.on_complete = command;
                self.manager.set_settings(self.settings.clone());
            }
            Message::Show(key, show) => {
                self.settings.toggled.retain(|toggled| toggled != key);
                if show != shown_by_default(key) {
                    self.settings.toggled.push(key.to_owned());
                }
                self.manager.set_settings(self.settings.clone());
            }
            Message::FileDropped(path) => {
                if self.dialog.is_none() {
                    self.dropped(&path);
                }
            }
            Message::ProxyChanged(proxy) => {
                self.settings.proxy = proxy.trim().to_owned();
                self.manager.set_settings(self.settings.clone());
            }
            Message::InstallTool(tool) => {
                self.installing = true;
                self.error = None;
                let (done, installed) = iced::futures::channel::oneshot::channel();
                std::thread::spawn(move || done.send(tool.install()));
                return Task::perform(installed, move |outcome| {
                    Message::ToolInstalled(tool, outcome.unwrap_or(false))
                });
            }
            Message::ToolInstalled(tool, installed) => {
                self.installing = false;
                if installed {
                    self.dialog = None;
                    for item in &self.items {
                        if missing_tool(item) == Some(tool) {
                            self.manager.resume(item.id);
                        }
                    }
                } else {
                    self.error = Some(t.tool_failed.replace("{tool}", tool.name()));
                }
            }
            Message::ClipboardRead(content) => {
                // Offer the copied link, as long as nothing was typed yet.
                let link = content.as_deref().map(str::trim).filter(|c| is_link(c));
                if let Some(link) = link
                    && self.dialog == Some(Dialog::Add)
                    && self.url.is_empty()
                {
                    self.url = link.to_owned();
                }
            }
            Message::UserChanged(user) => self.user = user,
            Message::PasswordChanged(password) => self.password = password,
            Message::SortToggled(sort) => {
                self.settings.sort_by_type = sort;
                self.manager.set_settings(self.settings.clone());
            }
            Message::IncomingToggled(incoming) => {
                self.settings.torrent_incoming = incoming;
                self.manager.set_settings(self.settings.clone());
            }
            Message::UpdatesToggled(check) => {
                self.settings.check_updates = check;
                self.manager.set_settings(self.settings.clone());
            }
            Message::UpdateChecked(outcome, asked) => {
                self.update = match outcome {
                    Ok(Some(update)) => UpdateState::Available(update),
                    Ok(None) => UpdateState::UpToDate,
                    Err(error) => UpdateState::Failed(error),
                };
                // Unasked, only good news is worth interrupting for.
                if !asked
                    && self.dialog.is_none()
                    && matches!(self.update, UpdateState::Available(_))
                {
                    self.dialog = Some(Dialog::Update);
                }
            }
            Message::OpenUpdatePage => {
                let page = match &self.update {
                    UpdateState::Available(update) => update.page.as_str(),
                    _ => dm_core::RELEASES_PAGE,
                };
                let _ = open::that(page);
            }
            Message::InstallUpdate => {
                let UpdateState::Available(update) = &self.update else {
                    return Task::none();
                };
                let Some(installer) = update.installer.clone() else {
                    return Task::none();
                };
                let progress = Arc::new(dm_core::Progress::default());
                self.update = UpdateState::Downloading(update.clone(), progress.clone());
                return Task::perform(
                    fetch_installer(installer, progress),
                    Message::UpdateDownloaded,
                );
            }
            Message::UpdateDownloaded(outcome) => {
                let started = outcome.and_then(|installer| {
                    open::that(&installer).map_err(|error| error.to_string())
                });
                match started {
                    // The installer replaces this program, which must not be running.
                    Ok(()) => return iced::exit(),
                    Err(error) => self.update = UpdateState::Failed(error),
                }
            }
            Message::TorrentPortChanged(typed) => {
                let digits: String = typed.chars().filter(char::is_ascii_digit).take(5).collect();
                // Above 65535 is no port: the last digit is not taken.
                if digits.is_empty() || digits.parse::<u16>().is_ok() {
                    self.settings.torrent_port = digits.parse().unwrap_or(0);
                    self.torrent_port = digits;
                    self.manager.set_settings(self.settings.clone());
                }
            }
            Message::ShowDuplicate => {
                self.selected = self.duplicate.take();
                self.category = Category::All;
                self.queue_filter = None;
                self.dialog = None;
            }
            Message::OpenDuplicate => {
                let existing = self
                    .items
                    .iter()
                    .find(|item| Some(item.id) == self.duplicate);
                if let Some(path) = existing.and_then(|item| item.path.as_ref()) {
                    self.error = open::that(path).err().map(|e| e.to_string());
                }
                if self.error.is_none() {
                    self.duplicate = None;
                    self.dialog = None;
                }
            }
            Message::OfferExtractToggled(offer) => {
                self.settings.offer_extract = offer;
                self.manager.set_settings(self.settings.clone());
            }
            Message::Extract(id) => {
                if matches!(self.dialog, Some(Dialog::Extract)) {
                    self.dialog = None;
                }
                let archive = self.items.iter().find(|item| item.id == id);
                let Some(archive) = archive.and_then(|item| item.path.clone()) else {
                    return Task::none();
                };
                self.extracting = true;
                self.error = None;
                self.notice = Some(format!("{}…", t.extracting));
                let (done, unpacked) = iced::futures::channel::oneshot::channel();
                std::thread::spawn(move || {
                    let outcome = dm_core::extract(&archive).map_err(|error| error.to_string());
                    done.send(outcome)
                });
                return Task::perform(unpacked, |outcome| {
                    Message::Extracted(outcome.unwrap_or_else(|_| Err(String::new())))
                });
            }
            Message::Extracted(outcome) => {
                self.extracting = false;
                match outcome {
                    Ok(folder) => {
                        self.notice = Some(format!("{}: {}", t.extracted_to, folder.display()));
                        let _ = open::that(folder);
                    }
                    Err(error) => {
                        self.notice = None;
                        self.error = Some(self.language.error(&error));
                    }
                }
            }
            Message::SeedToggled(seed) => {
                self.settings.seed = seed;
                self.manager.set_settings(self.settings.clone());
            }
            Message::SeedRatioChanged(typed) => {
                self.seed_ratio = typed.chars().filter(char::is_ascii_digit).take(5).collect();
                self.settings.seed_ratio = self.seed_ratio.parse().unwrap_or(0);
                self.manager.set_settings(self.settings.clone());
            }
            Message::DarkToggled(dark) => {
                self.settings.dark = dark;
                self.manager.set_settings(self.settings.clone());
            }
            Message::ScheduleToggled(enabled) => {
                self.settings.schedule = enabled.then_some(Schedule {
                    start: 22 * 60,
                    stop: 6 * 60,
                });
                self.manager.set_settings(self.settings.clone());
            }
            Message::ScheduleStart(hour) => {
                if let Some(schedule) = &mut self.settings.schedule {
                    schedule.start = hour.minutes();
                    self.manager.set_settings(self.settings.clone());
                }
            }
            Message::ScheduleStop(hour) => {
                if let Some(schedule) = &mut self.settings.schedule {
                    schedule.stop = hour.minutes();
                    self.manager.set_settings(self.settings.clone());
                }
            }
            Message::Browse => {
                let dialog = rfd::AsyncFileDialog::new()
                    .set_title(t.choose_folder)
                    .set_directory(&self.settings.download_dir);
                return Task::perform(dialog.pick_folder(), |picked| {
                    Message::FolderPicked(picked.map(|folder| folder.path().to_owned()))
                });
            }
            Message::FolderPicked(Some(folder)) => {
                self.settings.download_dir = folder;
                self.manager.set_settings(self.settings.clone());
            }
            Message::FolderPicked(None) | Message::Cursor(_) => {}
        }
        self.items = self.manager.list();
        // An archive that has just finished: offer once to unpack it.
        for item in &self.items {
            if item.status == Status::Completed
                && self.finished.insert(item.id)
                && self.settings.offer_extract
                && self.dialog.is_none()
                && is_finished_archive(item)
            {
                self.offered = Some(item.id);
                self.dialog = Some(Dialog::Extract);
            }
        }
        let mut missing = self.items.iter().filter_map(missing_tool);
        if self.dialog.is_none()
            && let Some(tool) = missing.find(|tool| !self.tools_offered.contains(tool))
        {
            self.tools_offered.push(tool);
            self.error = None;
            self.dialog = Some(Dialog::MissingTool(tool));
        }
        Task::none()
    }

    fn perform(&mut self, action: Action) -> Option<Task<Message>> {
        if !self.is_enabled(action) {
            return None;
        }
        let with_status = |items: &[DownloadInfo], wanted: &[Status]| -> Vec<i64> {
            items
                .iter()
                .filter(|item| wanted.contains(&item.status))
                .map(|item| item.id)
                .collect()
        };
        match action {
            Action::AddUrl => {
                self.error = None;
                self.duplicate = None;
                self.dialog = Some(Dialog::Add);
                return Some(iced::clipboard::read().map(Message::ClipboardRead));
            }
            Action::Options => self.dialog = Some(Dialog::Options),
            Action::About => self.dialog = Some(Dialog::About),
            Action::Properties => {
                self.forget_copies();
                self.error = None;
                self.dialog = Some(Dialog::Properties);
            }
            Action::CheckUpdates => {
                self.dialog = Some(Dialog::Update);
                if !matches!(self.update, UpdateState::Downloading(..)) {
                    self.update = UpdateState::Checking;
                    return Some(check_for_update(true));
                }
            }
            Action::Extract => {
                let id = self.selected?;
                return Some(Task::done(Message::Extract(id)));
            }
            Action::Browsers => {
                self.browsers = None;
                self.dialog = Some(Dialog::Browsers);
            }
            Action::Customize => self.dialog = Some(Dialog::Customize),
            Action::Queues => self.dialog = Some(Dialog::Queues),
            Action::MoveTo(queue) => self.manager.move_to_queue(self.selected?, queue),
            Action::Grab => {
                self.error = None;
                self.dialog = Some(Dialog::Grab);
            }
            Action::Exit => return Some(iced::exit()),
            Action::Resume => self.manager.resume(self.selected?),
            Action::Stop => self.manager.pause(self.selected?),
            Action::Delete => {
                self.manager.remove(self.selected.take()?);
            }
            Action::OpenFolder => {
                let t = self.language.text();
                self.error = open::that(&self.selected_item()?.dir)
                    .err()
                    .map(|e| format!("{}: {e}", t.cannot_open_folder));
            }
            Action::ResumeAll => {
                for id in with_status(&self.items, &[Status::Paused, Status::Failed]) {
                    self.manager.resume(id);
                }
            }
            Action::StopAll => {
                for id in with_status(&self.items, &[Status::Running, Status::Queued]) {
                    self.manager.pause(id);
                }
                for item in self.items.iter().filter(|item| item.seeding) {
                    self.manager.pause(item.id);
                }
            }
            Action::DeleteCompleted => {
                // Only the list entries go; the downloaded files stay on disk.
                for id in with_status(&self.items, &[Status::Completed]) {
                    self.manager.remove(id);
                }
            }
            Action::ToggleCategories => self.show_categories = !self.show_categories,
            Action::Sort(sort) => self.sort = sort,
        }
        None
    }

    fn add(&mut self) {
        let t = self.language.text();
        let url = self.url.trim();
        let sha256 = self.sha256.trim();
        if !is_link(url) {
            self.error = Some(t.bad_link.into());
            return;
        }
        if !sha256.is_empty()
            && (sha256.len() != 64 || !sha256.chars().all(|c| c.is_ascii_hexdigit()))
        {
            self.error = Some(t.bad_sha256.into());
            return;
        }
        // Once told, asking again means: download it again.
        if self.duplicate.is_none()
            && let Some(existing) = self.items.iter().find(|item| same_address(&item.url, url))
        {
            self.duplicate = Some(existing.id);
            self.error = None;
            return;
        }
        let mut headers = Vec::new();
        if !self.user.is_empty() {
            let credentials = format!("{}:{}", self.user, self.password);
            let value = format!("Basic {}", base64(credentials.as_bytes()));
            headers.push(("Authorization".to_owned(), value));
        }
        let request = NewDownload {
            url: url.to_owned(),
            headers,
            dir: self
                .add_dir
                .clone()
                .unwrap_or_else(|| self.settings.download_dir.clone()),
            sha256: (!sha256.is_empty()).then(|| sha256.to_owned()),
            queue: self.add_queue,
            only_files: chosen_files(self.contents.as_deref()),
            ..NewDownload::default()
        };
        match self.manager.add(request) {
            Ok(id) => {
                self.url.clear();
                self.contents = None;
                self.add_dir = None;
                self.sha256.clear();
                self.user.clear();
                self.password.clear();
                self.error = None;
                self.duplicate = None;
                self.dialog = None;
                self.selected = Some(id);
            }
            Err(error) => self.error = Some(format!("{}: {error}", t.cannot_add)),
        }
    }

    /// The downloads of the current category, in the chosen order.
    fn visible(&self) -> Vec<&DownloadInfo> {
        let mut items: Vec<&DownloadInfo> = self
            .items
            .iter()
            .filter(|item| self.category.contains(item))
            .filter(|item| {
                self.queue_filter
                    .is_none_or(|queue| self.settings.queue_of(item.queue) == queue)
            })
            .collect();
        match self.sort {
            Sort::Added => {}
            Sort::Name => items.sort_by_key(|item| item.name.to_lowercase()),
            Sort::Size => items.sort_by_key(|item| std::cmp::Reverse(item.total)),
            Sort::Status => items.sort_by_key(|item| match item.status {
                Status::Running => 0,
                Status::Queued => 1,
                Status::Paused => 2,
                Status::Failed => 3,
                Status::Completed => 4,
            }),
        }
        items
    }

    // ----- view ------------------------------------------------------------

    fn view(&self) -> Element<'_, Message> {
        let t = self.language.text();
        let mut body = row![].height(Fill);
        if self.show_categories {
            body = body.push(self.category_panel(t)).push(rule::vertical(1));
        }
        body = body.push(self.table(t));

        let mut page = column![self.menu_bar(t), rule::horizontal(1)];
        if Tool::ALL.into_iter().any(|tool| self.shown(tool.key())) {
            page = page.push(self.toolbar(t)).push(rule::horizontal(1));
        }
        let page = page
            .push(body)
            .push(rule::horizontal(1))
            .push(self.status_bar(t));

        let mut layers = stack![mouse_area(page).on_move(Message::Cursor)];
        if let Some(menu) = self.menu {
            layers = layers.push(self.menu_overlay(menu, t));
        }
        if let Some(at) = self.context {
            layers = layers.push(self.context_overlay(at, t));
        }
        if let Some(dialog) = self.dialog {
            let content = match dialog {
                Dialog::Add => self.add_dialog(t),
                Dialog::Options => self.options_dialog(t),
                Dialog::About => about_dialog(t),
                Dialog::MissingTool(tool) => self.tool_dialog(tool, t),
                Dialog::Customize => self.customize_dialog(t),
                Dialog::Grab => self.grab_dialog(t),
                Dialog::Queues => self.queues_dialog(t),
                Dialog::Browsers => self.browsers_dialog(t),
                Dialog::Update => self.update_dialog(t),
                Dialog::Extract => self.extract_dialog(t),
                Dialog::Properties => self.properties_dialog(t),
            };
            layers = layers.push(modal(content));
        }
        layers.into()
    }

    fn menu_bar(&self, t: &'static Text) -> Element<'_, Message> {
        let titles = Menu::ALL.into_iter().map(|menu| {
            button(text(menu.title(t)).size(13))
                .on_press(Message::ToggleMenu(menu))
                .style(flat_button(self.menu == Some(menu)))
                .padding([4, 10])
                .width(menu.title_width(t))
                .into()
        });
        container(row(titles))
            .height(MENU_BAR_HEIGHT)
            .width(Fill)
            .style(bar_style)
            .into()
    }

    fn menu_entries(&self, menu: Menu, t: &'static Text) -> Vec<Option<(String, Action)>> {
        let entry = |label: &str, action| Some((label.to_owned(), action));
        // The current choice of a group is marked with a bullet.
        let choice = |label: &str, current: bool, action| {
            let mark = if current { "•  " } else { "    " };
            Some((format!("{mark}{label}"), action))
        };
        match menu {
            Menu::Tasks => vec![
                entry(t.new_download, Action::AddUrl),
                entry(t.grab, Action::Grab),
                None,
                entry(t.exit, Action::Exit),
            ],
            Menu::File => vec![
                entry(t.stop, Action::Stop),
                entry(t.delete, Action::Delete),
                entry(t.resume, Action::Resume),
                None,
                entry(t.open_folder, Action::OpenFolder),
                entry(t.extract, Action::Extract),
            ]
            .into_iter()
            .chain(self.move_entries(t))
            .collect(),
            Menu::Downloads => vec![
                entry(t.resume_all, Action::ResumeAll),
                entry(t.stop_all, Action::StopAll),
                None,
                entry(t.delete_completed, Action::DeleteCompleted),
                None,
                entry(t.queues_menu, Action::Queues),
                entry(t.options, Action::Options),
            ],
            Menu::View => {
                let toggle = if self.show_categories {
                    t.hide_categories
                } else {
                    t.show_categories
                };
                let sort = |label, sort| choice(label, self.sort == sort, Action::Sort(sort));
                vec![
                    entry(toggle, Action::ToggleCategories),
                    entry(t.customize, Action::Customize),
                    None,
                    sort(t.sort_added, Sort::Added),
                    sort(t.sort_name, Sort::Name),
                    sort(t.sort_size, Sort::Size),
                    sort(t.sort_status, Sort::Status),
                ]
            }
            Menu::Help => vec![
                entry(t.browsers_menu, Action::Browsers),
                entry(t.update_menu, Action::CheckUpdates),
                None,
                entry(t.about, Action::About),
            ],
        }
    }

    /// "Move to" entries of the File menu: one per queue the selected
    /// download is not in, once there is more than the main queue.
    fn move_entries(&self, t: &'static Text) -> Vec<Option<(String, Action)>> {
        if self.settings.queues.is_empty() {
            return Vec::new();
        }
        let current = self
            .selected_item()
            .map(|item| self.settings.queue_of(item.queue));
        let moves = self
            .queue_choices(t)
            .into_iter()
            .filter(|choice| Some(choice.id) != current)
            .map(|choice| {
                Some((
                    format!("{} {}", t.move_to, choice.name),
                    Action::MoveTo(choice.id),
                ))
            });
        std::iter::once(None).chain(moves).collect()
    }

    fn menu_overlay(&self, menu: Menu, t: &'static Text) -> Element<'_, Message> {
        let panel = menu_panel(&self.enabled_entries(self.menu_entries(menu, t)));
        let left = Menu::ALL
            .into_iter()
            .take_while(|before| *before != menu)
            .map(|before| before.title_width(t))
            .sum();
        let offset = Padding {
            top: MENU_BAR_HEIGHT,
            left,
            ..Padding::ZERO
        };
        // A click anywhere else closes the menu.
        mouse_area(container(panel).padding(offset).width(Fill).height(Fill))
            .on_press(Message::CloseMenu)
            .into()
    }

    /// What the right-click menu of a download offers.
    fn context_entries(&self, t: &'static Text) -> Vec<Option<(String, Action)>> {
        let entry = |label: &str, action| Some((label.to_owned(), action));
        vec![
            entry(t.resume, Action::Resume),
            entry(t.stop, Action::Stop),
            entry(t.stop_all, Action::StopAll),
            None,
            entry(t.delete, Action::Delete),
            entry(t.delete_completed, Action::DeleteCompleted),
        ]
        .into_iter()
        .chain(self.move_entries(t))
        .chain([
            None,
            entry(t.open_folder, Action::OpenFolder),
            entry(t.extract, Action::Extract),
            None,
            entry(t.properties, Action::Properties),
        ])
        .collect()
    }

    fn enabled_entries(
        &self,
        entries: Vec<Option<(String, Action)>>,
    ) -> Vec<Option<(String, Action, bool)>> {
        entries
            .into_iter()
            .map(|entry| entry.map(|(label, action)| (label, action, self.is_enabled(action))))
            .collect()
    }

    /// The right-click menu, opened at the pointer but kept inside the window.
    fn context_overlay(&self, at: iced::Point, t: &'static Text) -> Element<'_, Message> {
        let entries = self.enabled_entries(self.context_entries(t));
        let height = entries
            .iter()
            .map(|entry| if entry.is_some() { 30.0 } else { 9.0 })
            .sum::<f32>()
            + 8.0;
        let menu = responsive(move |size| {
            let offset = Padding {
                top: at.y.min((size.height - height).max(0.0)),
                left: at.x.min((size.width - MENU_WIDTH).max(0.0)),
                ..Padding::ZERO
            };
            container(menu_panel(&entries))
                .padding(offset)
                .width(Fill)
                .height(Fill)
                .into()
        });
        // A click anywhere else closes it.
        mouse_area(menu)
            .on_press(Message::CloseMenu)
            .on_right_press(Message::CloseMenu)
            .into()
    }

    /// Ends the search for copies, and forgets what it found.
    fn forget_copies(&mut self) {
        if let Some(cancel) = self.searching.take() {
            cancel.cancel();
        }
        self.copies = None;
        self.mirror.clear();
    }

    fn change_mirrors(&self, change: impl FnOnce(&mut Vec<String>)) {
        if let Some(item) = self.selected_item() {
            let mut mirrors = item.mirrors.clone();
            change(&mut mirrors);
            let mut seen = std::collections::HashSet::from([item.url.clone()]);
            mirrors.retain(|url| seen.insert(url.clone()));
            self.manager.set_mirrors(item.id, mirrors);
        }
    }

    /// Where the file comes from, and what can be done to find it elsewhere.
    fn sources_section<'a>(
        &'a self,
        item: &'a DownloadInfo,
        t: &'static Text,
    ) -> Element<'a, Message> {
        let address = |url: &str| {
            text(url.to_owned())
                .size(12)
                .wrapping(text::Wrapping::Glyph)
                .width(Fill)
        };
        let mut list = column![].spacing(6);
        for source in item
            .sources
            .iter()
            .filter(|source| !source.origin && !item.mirrors.contains(&source.url))
        {
            let state = source_state(source, t);
            list = list.push(row![address(&source.url), text(state).size(12)].spacing(8));
        }
        for url in &item.mirrors {
            let source = item.sources.iter().find(|source| source.url == *url);
            let state = source.map_or(t.source_wait.to_owned(), |s| source_state(s, t));
            list = list.push(
                row![
                    address(url),
                    text(state).size(12),
                    button(text("✕").size(12))
                        .on_press(Message::MirrorRemove(url.clone()))
                        .style(button::secondary)
                        .padding([2, 8]),
                ]
                .spacing(8)
                .align_y(Center),
            );
        }
        if let Some(Ok(copies)) = &self.copies {
            for url in copies {
                list = list.push(
                    row![
                        address(url),
                        button(text(t.mirror_use).size(12))
                            .on_press(Message::MirrorUse(url.clone()))
                            .padding([2, 8]),
                    ]
                    .spacing(8)
                    .align_y(Center),
                );
            }
        }
        // Leaves room for the scroll bar.
        let list = container(list).padding(Padding::ZERO.right(12));
        let mut section = column![
            text(t.sources).size(13),
            container(scrollable(list)).max_height(170),
            row![
                text_input(t.mirror_hint, &self.mirror)
                    .on_input(Message::MirrorChanged)
                    .on_submit(Message::MirrorAdd)
                    .size(13),
                button(text(t.mirror_add).size(13))
                    .on_press(Message::MirrorAdd)
                    .style(button::secondary)
                    .padding([5, 12]),
            ]
            .spacing(8),
        ]
        .spacing(8);
        if let Some(error) = &self.error {
            section = section.push(text(error.clone()).size(12).style(text::danger));
        }
        section = match &self.copies {
            Some(Ok(copies)) if copies.is_empty() => {
                section.push(text(t.copies_none).size(12).style(text::secondary))
            }
            Some(Ok(_)) => section.push(text(t.copies_check).size(12).style(text::secondary)),
            Some(Err(error)) => {
                let error = self.language.error(error);
                section.push(text(error).size(12).style(text::danger))
            }
            None => section,
        };
        let searching = self.searching.is_some();
        let label = match searching {
            true => t.copies_searching,
            false => t.copies_find,
        };
        let note = format!(
            "{} {}",
            t.copies_note,
            search_host(&self.settings.search_url)
        );
        section
            .push(
                row![
                    button(text(label).size(13))
                        .on_press_maybe((!searching).then_some(Message::FindCopies))
                        .style(button::secondary)
                        .padding([5, 12]),
                    text(note).size(12).style(text::secondary),
                ]
                .spacing(8)
                .align_y(Center),
            )
            .into()
    }

    fn properties_dialog(&self, t: &'static Text) -> Element<'_, Message> {
        let mut details = column![].spacing(6);
        if let Some(item) = self.selected_item() {
            let queue = self
                .queue_choices(t)
                .into_iter()
                .find(|choice| choice.id == self.settings.queue_of(item.queue))
                .map(|choice| choice.name)
                .unwrap_or_default();
            let category = FileKind::of(&item.name)
                .and_then(|kind| {
                    Category::TREE
                        .into_iter()
                        .find(|(category, _)| category.kind() == Some(kind))
                })
                .map(|(category, _)| category.label(t))
                .unwrap_or(t.cat_all);
            let size = item
                .total
                .map(|total| format_bytes(total, &t.units))
                .unwrap_or_default();
            let saved = item.path.as_ref().map(|path| path.display().to_string());
            let lines = [
                (t.col_name, item.name.clone()),
                (t.col_url, item.url.clone()),
                (t.prop_folder, item.dir.display().to_string()),
                (t.prop_saved_as, saved.unwrap_or_default()),
                (t.prop_category, category.to_owned()),
                (t.queue, queue),
                (t.col_size, size),
                (t.col_status, status_cell(item, t)),
            ];
            for (label, value) in lines {
                details = details.push(
                    row![
                        text(label).size(13).style(text::secondary).width(110),
                        text(value)
                            .size(13)
                            .wrapping(text::Wrapping::Glyph)
                            .width(Fill),
                    ]
                    .spacing(8),
                );
            }
            if is_web_link(&item.url) && item.status != Status::Completed {
                details = details
                    .push(rule::horizontal(1))
                    .push(self.sources_section(item, t));
            }
        }
        column![
            text(t.properties).size(16),
            details,
            row![space::horizontal(), close_button(t)],
        ]
        .spacing(12)
        .into()
    }

    fn toolbar(&self, t: &'static Text) -> Element<'_, Message> {
        let labels = self.shown(TOOL_LABELS);
        let tools = Tool::ALL
            .into_iter()
            .filter(|tool| self.shown(tool.key()))
            .map(|tool| {
                let enabled = self.is_enabled(tool.action());
                let icon = svg(tool.icon()).width(30).height(30).opacity(if enabled {
                    1.0_f32
                } else {
                    0.3
                });
                let face: Element<'_, Message> = if labels {
                    column![icon, text(tool.label(t)).size(12)]
                        .spacing(4)
                        .align_x(Center)
                        .into()
                } else {
                    icon.into()
                };
                button(face)
                    .on_press_maybe(enabled.then_some(Message::Do(tool.action())))
                    .style(flat_button(false))
                    .padding([6, 12])
                    .into()
            });
        container(row(tools).spacing(2))
            .padding([4, 6])
            .width(Fill)
            .style(bar_style)
            .into()
    }

    fn grab_dialog(&self, t: &'static Text) -> Element<'_, Message> {
        let grabber = &self.grabber;
        let idle = grabber.running.is_none();
        let mut content = column![
            text(t.grab.trim_end_matches('…')).size(16),
            text(t.grab_start).size(13),
            text_input("https://", &grabber.url)
                .on_input(Message::GrabUrlChanged)
                .on_submit(Message::GrabStart)
                .padding(8),
            row![
                text(t.grab_depth).size(13),
                pick_list(GRAB_DEPTHS, Some(grabber.depth), Message::GrabDepth).text_size(13),
                space::horizontal(),
                text(t.grab_types).size(13),
                text_input(t.grab_types_hint, &grabber.filter)
                    .on_input(Message::GrabFilterChanged)
                    .size(13)
                    .width(130),
            ]
            .spacing(8)
            .align_y(Center),
        ]
        .spacing(10);

        if let Some((progress, _)) = &grabber.running {
            let status = format!(
                "{} {}, {} {}…",
                progress.pages(),
                t.grab_pages,
                progress.files(),
                t.grab_files
            );
            content = content.push(text(status).size(13));
        }
        let mut chosen = 0;
        if let Some(found) = &grabber.found {
            chosen = found.iter().filter(|(_, ticked)| *ticked).count();
            if found.is_empty() {
                content = content.push(text(t.grab_none).size(13));
            } else {
                let files = found.iter().enumerate().map(|(index, (file, ticked))| {
                    checkbox(*ticked)
                        .label(file.name.as_str())
                        .text_size(13)
                        .on_toggle(move |ticked| Message::GrabTick(index, ticked))
                        .into()
                });
                content = content
                    .push(
                        checkbox(chosen == found.len())
                            .label(format!("{} ({})", t.grab_all, found.len()))
                            .text_size(13)
                            .on_toggle(Message::GrabTickAll),
                    )
                    .push(scrollable(column(files).spacing(4).width(Fill)).height(190));
            }
        }
        if let Some(error) = &self.error {
            content = content.push(text(error).size(13).style(text::danger));
        }
        let mut buttons = row![
            space::horizontal(),
            button(text(t.cancel).size(13))
                .on_press(Message::CloseDialog)
                .style(button::secondary)
                .padding([6, 16]),
            button(text(t.grab_explore).size(13))
                .on_press_maybe(idle.then_some(Message::GrabStart))
                .style(if chosen > 0 {
                    button::secondary
                } else {
                    button::primary
                })
                .padding([6, 16]),
        ]
        .spacing(8);
        if chosen > 0 {
            buttons = buttons.push(
                button(text(format!("{} ({chosen})", t.grab_download)).size(13))
                    .on_press(Message::GrabDownload)
                    .padding([6, 16]),
            );
        }
        content.push(buttons).into()
    }

    fn customize_dialog(&self, t: &'static Text) -> Element<'_, Message> {
        let tick = |label: &'static str, key: &'static str| -> Element<'_, Message> {
            checkbox(self.shown(key))
                .label(label)
                .text_size(13)
                .on_toggle(move |show| Message::Show(key, show))
                .into()
        };
        let columns = Column::ALL.map(|column| tick(column.label(t), column.key()));
        let tools = Tool::ALL.map(|tool| tick(tool.label(t), tool.key()));
        column![
            text(t.customize_title).size(16),
            row![
                column![text(t.columns).size(13), column(columns).spacing(6)]
                    .spacing(10)
                    .width(Fill),
                column![
                    text(t.toolbar).size(13),
                    column(tools).spacing(6),
                    rule::horizontal(1),
                    tick(t.tool_labels, TOOL_LABELS),
                ]
                .spacing(10)
                .width(Fill),
            ]
            .spacing(20),
            row![space::horizontal(), close_button(t)],
        ]
        .spacing(14)
        .into()
    }

    fn category_panel(&self, t: &'static Text) -> Element<'_, Message> {
        let entries = Category::TREE.into_iter().map(|(category, nested)| {
            let indent = if nested { 26.0 } else { 8.0 };
            button(text(category.label(t)).size(13))
                .on_press(Message::Filter(category))
                .style(flat_button(self.category == category))
                .padding(Padding {
                    left: indent,
                    ..Padding::from([3, 8])
                })
                .width(Fill)
                .into()
        });
        let queue_entry = |label: String, queue: Option<u32>| -> Element<'_, Message> {
            button(text(label).size(13))
                .on_press(Message::FilterQueue(queue))
                .style(flat_button(self.queue_filter == queue))
                .padding(Padding {
                    left: 26.0,
                    ..Padding::from([3, 8])
                })
                .width(Fill)
                .into()
        };
        let queues = std::iter::once(queue_entry(t.queue_all.to_owned(), None)).chain(
            self.queue_choices(t)
                .into_iter()
                .map(|choice| queue_entry(choice.name, Some(choice.id))),
        );
        column![
            container(text(t.categories).size(13)).padding([6, 8]),
            column(entries),
            container(text(t.queues).size(13)).padding([10, 8]),
            scrollable(column(queues)),
        ]
        .width(230)
        .into()
    }

    fn table(&self, t: &'static Text) -> Element<'_, Message> {
        let columns: Vec<Column> = Column::ALL
            .into_iter()
            .filter(|column| self.shown(column.key()))
            .collect();
        let titles = columns
            .iter()
            .map(|column| (column.label(t).to_owned(), column.width()))
            .collect();
        let header = container(table_row(t.col_name.to_owned(), titles))
            .padding([5, 8])
            .style(bar_style);

        let items = self.visible();
        let rows: Element<'_, Message> = if items.is_empty() {
            center(text(t.empty).size(13).style(text::secondary)).into()
        } else {
            let rows = items.into_iter().map(|item| {
                let cells = columns
                    .iter()
                    .map(|column| (column.cell(item, t), column.width()))
                    .collect();
                let line = button(table_row(item.name.clone(), cells))
                    .on_press(Message::Select(item.id))
                    .style(flat_button(self.selected == Some(item.id)))
                    .padding([4, 8])
                    .width(Fill);
                mouse_area(line)
                    .on_right_press(Message::ContextMenu(item.id))
                    .into()
            });
            scrollable(column(rows)).height(Fill).into()
        };
        column![header, rule::horizontal(1), rows]
            .width(Fill)
            .into()
    }

    fn status_bar(&self, t: &'static Text) -> Element<'_, Message> {
        // An error from the last command wins; otherwise the reason the
        // selected download failed; otherwise a summary.
        let failure = self
            .selected_item()
            .filter(|item| matches!(item.status, Status::Failed | Status::Completed))
            .and_then(|item| item.error.as_deref())
            .map(|error| self.language.error(error));
        let problem = match self.dialog {
            None => self.error.clone().or(failure),
            Some(_) => failure,
        };
        let held = self.items.iter().any(|item| {
            let queue = self.settings.queue_of(item.queue);
            item.status == Status::Queued
                && self
                    .settings
                    .queue_limits(queue)
                    .1
                    .is_some_and(|schedule| !schedule.contains(self.minute))
        });
        let notice = self.notice.as_ref().filter(|_| self.dialog.is_none());
        let left = match (problem, notice) {
            (Some(problem), _) => text(problem).size(12).style(text::danger),
            (None, Some(notice)) => text(notice).size(12),
            // Queued downloads held back by the schedule deserve a word.
            (None, None) if held => text(t.schedule_waiting).size(12),
            (None, None) => text(format!("{} {}", self.items.len(), t.downloads)).size(12),
        };
        let speed: u64 = self.items.iter().map(|item| item.speed).sum();
        let right = if speed > 0 {
            format!("{}/s", format_bytes(speed, &t.units))
        } else {
            String::new()
        };
        container(row![left, space::horizontal(), text(right).size(12)])
            .padding([4, 10])
            .width(Fill)
            .style(bar_style)
            .into()
    }

    fn add_dialog(&self, t: &'static Text) -> Element<'_, Message> {
        let mut content = column![
            text(t.new_download.trim_end_matches('…')).size(16),
            text(t.address).size(13),
            text_input("https://", &self.url)
                .on_input(Message::UrlChanged)
                .on_submit(Message::SubmitAdd)
                .padding(8),
            text(t.sha256).size(13),
            text_input("", &self.sha256)
                .on_input(Message::Sha256Changed)
                .on_submit(Message::SubmitAdd)
                .padding(8),
            row![
                column![
                    text(t.user).size(13),
                    text_input("", &self.user)
                        .on_input(Message::UserChanged)
                        .on_submit(Message::SubmitAdd)
                        .padding(8),
                ]
                .spacing(8),
                column![
                    text(t.password).size(13),
                    text_input("", &self.password)
                        .secure(true)
                        .on_input(Message::PasswordChanged)
                        .on_submit(Message::SubmitAdd)
                        .padding(8),
                ]
                .spacing(8),
            ]
            .spacing(12),
        ]
        .spacing(8);

        // A torrent: its files can be listed and picked.
        if dm_core::is_torrent_link(self.url.trim()) {
            let label = if self.listing.is_some() {
                t.listing
            } else {
                t.choose_content
            };
            content = content.push(
                button(text(label).size(13))
                    .on_press_maybe(self.listing.is_none().then_some(Message::ListContents))
                    .style(button::secondary)
                    .padding([4, 10]),
            );
        }
        if let Some(files) = &self.contents {
            let files = files.iter().enumerate().map(|(index, (file, ticked))| {
                let label = format!("{}  ({})", file.name, format_bytes(file.size, &t.units));
                checkbox(*ticked)
                    .label(label)
                    .text_size(13)
                    .on_toggle(move |ticked| Message::ContentTick(index, ticked))
                    .into()
            });
            content = content.push(scrollable(column(files).spacing(4).width(Fill)).height(110));
        }

        let existing = self
            .items
            .iter()
            .find(|item| Some(item.id) == self.duplicate);
        let duplicate = existing.is_some();
        if let Some(item) = existing {
            let mut choices = row![
                button(text(t.show_it).size(13))
                    .on_press(Message::ShowDuplicate)
                    .style(button::secondary)
                    .padding([4, 10]),
            ]
            .spacing(8);
            let finished = item.status == Status::Completed;
            if finished && item.path.as_ref().is_some_and(|path| path.exists()) {
                choices = choices.push(
                    button(text(t.open_file).size(13))
                        .on_press(Message::OpenDuplicate)
                        .style(button::secondary)
                        .padding([4, 10]),
                );
            }
            let notice = format!(
                "{}: {} ({})",
                t.already_listed,
                item.name,
                status_cell(item, t)
            );
            content = content
                .push(text(notice).size(13).style(text::warning))
                .push(choices);
        }

        let folder = self.add_dir.as_ref().unwrap_or(&self.settings.download_dir);
        content = content.push(text(t.save_to).size(13)).push(
            row![
                text(folder.display().to_string())
                    .size(13)
                    .wrapping(text::Wrapping::Glyph)
                    .width(Fill),
                button(text(t.change).size(13))
                    .on_press(Message::BrowseAdd)
                    .style(button::secondary)
                    .padding([4, 10]),
            ]
            .spacing(8)
            .align_y(Center),
        );
        if !self.settings.queues.is_empty() {
            let choices = self.queue_choices(t);
            let current = choices
                .iter()
                .find(|choice| choice.id == self.add_queue)
                .cloned();
            content = content.push(
                row![
                    text(t.queue).size(13).width(Fill),
                    pick_list(choices, current, Message::AddQueuePicked).text_size(13),
                ]
                .spacing(8)
                .align_y(Center),
            );
        }
        if let Some(error) = &self.error {
            content = content.push(text(error).size(13).style(text::danger));
        }
        content
            .push(
                row![
                    space::horizontal(),
                    button(text(t.cancel).size(13))
                        .on_press(Message::CloseDialog)
                        .style(button::secondary)
                        .padding([6, 16]),
                    button(text(if duplicate { t.download_again } else { t.ok }).size(13))
                        .on_press(Message::SubmitAdd)
                        .padding([6, 22]),
                ]
                .spacing(8),
            )
            .into()
    }

    fn extract_dialog(&self, t: &'static Text) -> Element<'_, Message> {
        let archive = self.items.iter().find(|item| Some(item.id) == self.offered);
        let name = archive.map(|item| item.name.as_str()).unwrap_or_default();
        let mut buttons = row![space::horizontal()].spacing(8);
        if let Some(item) = archive {
            buttons = buttons.push(
                button(text(t.extract).size(13))
                    .on_press(Message::Extract(item.id))
                    .padding([6, 16]),
            );
        }
        column![
            text(t.extract_title).size(16),
            text(format!("{name} — {}", t.extract_offer)).size(13),
            checkbox(self.settings.offer_extract)
                .label(t.extract_always_offer)
                .text_size(13)
                .on_toggle(Message::OfferExtractToggled),
            buttons.push(close_button(t)),
        ]
        .spacing(12)
        .into()
    }

    fn update_dialog(&self, t: &'static Text) -> Element<'_, Message> {
        let note = |content: String| text(content).size(13);
        let mut content = column![text(t.update_title).size(16)].spacing(12);
        let mut buttons = row![space::horizontal()].spacing(8);
        let running = env!("CARGO_PKG_VERSION");
        match &self.update {
            UpdateState::Unknown | UpdateState::Checking => {
                content = content.push(note(t.update_checking.to_owned()));
            }
            UpdateState::UpToDate => {
                content = content.push(note(format!("{} ({running})", t.update_none)));
            }
            UpdateState::Failed(error) => {
                let error = self.language.error(error);
                content = content.push(note(error).style(text::danger));
                buttons = buttons.push(
                    button(text(t.update_page).size(13))
                        .on_press(Message::OpenUpdatePage)
                        .style(button::secondary)
                        .padding([6, 16]),
                );
            }
            UpdateState::Available(update) => {
                content = content.push(note(format!(
                    "{} {} ({running} → {})",
                    APP_NAME, t.update_found, update.version
                )));
                if update.installer.is_some() {
                    content = content.push(note(t.update_install_note.to_owned()));
                    buttons = buttons.push(
                        button(text(t.update_install).size(13))
                            .on_press(Message::InstallUpdate)
                            .padding([6, 16]),
                    );
                }
                buttons = buttons.push(
                    button(text(t.update_page).size(13))
                        .on_press(Message::OpenUpdatePage)
                        .style(button::secondary)
                        .padding([6, 16]),
                );
            }
            UpdateState::Downloading(update, progress) => {
                let done = match progress.total() {
                    Some(total) if total > 0 => {
                        format!(
                            "{:.0} %",
                            progress.downloaded() as f64 * 100.0 / total as f64
                        )
                    }
                    _ => format_bytes(progress.downloaded(), &t.units),
                };
                content = content.push(note(format!(
                    "{} {} — {done}",
                    t.update_downloading, update.version
                )));
            }
        }
        content
            .push(
                checkbox(self.settings.check_updates)
                    .label(t.update_auto)
                    .text_size(13)
                    .on_toggle(Message::UpdatesToggled),
            )
            .push(buttons.push(close_button(t)))
            .into()
    }

    fn browsers_dialog(&self, t: &'static Text) -> Element<'_, Message> {
        let mut content = column![
            text(t.browsers_title).size(16),
            text(t.browsers_text).size(13),
        ]
        .spacing(12);
        content = match &self.browsers {
            None => content,
            Some(Ok(())) => content.push(text(t.browsers_done).size(13).style(text::success)),
            Some(Err(error)) => content.push(
                text(format!("{}: {error}", t.browsers_failed))
                    .size(13)
                    .style(text::danger),
            ),
        };
        let mut buttons = row![
            button(text(t.browsers_connect).size(13))
                .on_press(Message::ConnectBrowsers)
                .padding([6, 16]),
        ]
        .spacing(8);
        if extension_folder().is_some() {
            buttons = buttons.push(
                button(text(t.browsers_folder).size(13))
                    .on_press(Message::OpenExtensionFolder)
                    .style(button::secondary)
                    .padding([6, 16]),
            );
        }
        content
            .push(buttons)
            .push(row![space::horizontal(), close_button(t)])
            .into()
    }

    fn queues_dialog(&self, t: &'static Text) -> Element<'_, Message> {
        let title = |content: &'static str| text(content).size(12).style(text::secondary);
        let header = row![
            title(t.queue_name).width(Fill),
            title(t.queue_at_once).width(64),
            title(t.queue_hours).width(214),
            space::horizontal().width(34),
        ]
        .spacing(8);
        let line = |id: u32, name: Element<'static, Message>, limits: (usize, Option<Schedule>)| {
            let (at_once, schedule) = limits;
            let mut line = row![
                container(name).width(Fill),
                pick_list(CONCURRENT_CHOICES, Some(at_once), move |count| {
                    Message::QueueConcurrent(id, count)
                })
                .text_size(13)
                .width(64),
                checkbox(schedule.is_some()).on_toggle(move |on| Message::QueueSchedule(id, on)),
                pick_list(
                    Hour::ALL,
                    schedule.map(|s| Hour::of(s.start)),
                    move |hour| { Message::QueueStart(id, hour) }
                )
                .text_size(13)
                .width(86),
                pick_list(Hour::ALL, schedule.map(|s| Hour::of(s.stop)), move |hour| {
                    Message::QueueStop(id, hour)
                })
                .text_size(13)
                .width(86),
            ]
            .spacing(8)
            .align_y(Center);
            line = if id == 0 {
                line.push(space::horizontal().width(34))
            } else {
                line.push(
                    button(text("✕").size(13))
                        .on_press(Message::QueueRemove(id))
                        .style(button::secondary)
                        .padding([4, 10])
                        .width(34),
                )
            };
            line
        };
        let main = line(
            0,
            text(t.queue_main).size(13).into(),
            self.settings.queue_limits(0),
        );
        let named = self.settings.queues.iter().map(|queue| {
            let id = queue.id;
            let name = text_input("", &queue.name)
                .on_input(move |name| Message::QueueName(id, name))
                .size(13);
            // The element must not borrow the queue: rebuild it from a copy.
            let name: Element<'static, Message> = Element::from(name).map(|message| message);
            line(id, name, self.settings.queue_limits(id)).into()
        });
        column![
            text(t.queues).size(16),
            header,
            main,
            column(named).spacing(8),
            row![
                button(text(t.queue_new).size(13))
                    .on_press(Message::QueueAdd)
                    .style(button::secondary)
                    .padding([6, 16]),
                space::horizontal(),
                close_button(t),
            ],
        ]
        .spacing(10)
        .into()
    }

    fn tool_dialog(&self, tool: Program, t: &'static Text) -> Element<'_, Message> {
        let named = |content: &str| content.replace("{tool}", tool.name());
        let needed = match tool {
            Program::Ffmpeg => t.ffmpeg_needed,
            Program::YtDlp => t.ytdlp_needed,
        };
        let mut content =
            column![text(named(t.tool_title)).size(16), text(needed).size(13),].spacing(12);
        let mut buttons = row![space::horizontal()].spacing(8);
        if tool.can_install() {
            let label = if self.installing {
                t.installing.to_owned()
            } else {
                named(t.install)
            };
            buttons = buttons.push(
                button(text(label).size(13))
                    .on_press_maybe((!self.installing).then_some(Message::InstallTool(tool)))
                    .padding([6, 16]),
            );
        } else {
            content = content.push(text(named(t.tool_manual)).size(13));
        }
        if let Some(error) = &self.error {
            content = content.push(text(error).size(13).style(text::danger));
        }
        buttons = buttons.push(
            button(text(t.close).size(13))
                .on_press(Message::CloseDialog)
                .style(button::secondary)
                .padding([6, 16]),
        );
        content.push(buttons).into()
    }

    fn options_dialog(&self, t: &'static Text) -> Element<'_, Message> {
        let schedule = self.settings.schedule;
        let label = |content: &'static str| text(content).size(13).width(Fill);
        let line = |name: &'static str, control: Element<'static, Message>| {
            row![label(name), control].spacing(8).align_y(Center)
        };
        let settings = column![
            text(t.save_to).size(13),
            row![
                text(self.settings.download_dir.display().to_string())
                    .size(13)
                    // A path has no spaces to wrap at.
                    .wrapping(text::Wrapping::Glyph)
                    .width(Fill),
                button(text(t.change).size(13))
                    .on_press(Message::Browse)
                    .style(button::secondary)
                    .padding([4, 10]),
            ]
            .spacing(8)
            .align_y(Center),
            rule::horizontal(1),
            line(
                t.at_once,
                pick_list(
                    CONCURRENT_CHOICES,
                    Some(self.settings.max_concurrent),
                    Message::MaxConcurrent
                )
                .text_size(13)
                .into()
            ),
            line(
                t.connections,
                pick_list(
                    CONNECTION_CHOICES,
                    Some(self.settings.connections),
                    Message::Connections
                )
                .text_size(13)
                .into()
            ),
            row![
                label(t.speed_limit),
                text_input(t.no_limit, &self.limit)
                    .on_input(Message::LimitChanged)
                    .size(13)
                    .width(90),
            ]
            .spacing(8)
            .align_y(Center),
            row![
                label(t.upload_limit),
                text_input(t.no_limit, &self.upload_limit)
                    .on_input(Message::UploadLimitChanged)
                    .size(13)
                    .width(90),
            ]
            .spacing(8)
            .align_y(Center),
            text(t.on_complete).size(13),
            text_input(
                &format!("\"program\" {}", dm_core::FILE_PLACEHOLDER),
                &self.settings.on_complete
            )
            .on_input(Message::CommandChanged)
            .size(13),
            row![
                label(t.proxy),
                text_input(t.proxy_hint, &self.settings.proxy)
                    .on_input(Message::ProxyChanged)
                    .size(13)
                    .width(230),
            ]
            .spacing(8)
            .align_y(Center),
            line(
                t.language,
                pick_list(Language::ALL, Some(self.language), Message::LanguagePicked)
                    .text_size(13)
                    .into()
            ),
            rule::horizontal(1),
            row![
                checkbox(schedule.is_some())
                    .label(t.schedule_only)
                    .text_size(13)
                    .on_toggle(Message::ScheduleToggled),
                space::horizontal(),
                pick_list(
                    Hour::ALL,
                    schedule.map(|s| Hour::of(s.start)),
                    Message::ScheduleStart
                )
                .text_size(13),
                text(t.and).size(13),
                pick_list(
                    Hour::ALL,
                    schedule.map(|s| Hour::of(s.stop)),
                    Message::ScheduleStop
                )
                .text_size(13),
            ]
            .spacing(8)
            .align_y(Center),
            checkbox(self.settings.mirrors)
                .label(t.mirrors_auto)
                .text_size(13)
                .on_toggle(Message::MirrorsToggled),
            row![
                label(t.search_engine),
                text_input(dm_core::DEFAULT_SEARCH, &self.settings.search_url)
                    .on_input(Message::SearchChanged)
                    .size(13)
                    .width(230),
            ]
            .spacing(8)
            .align_y(Center),
            checkbox(self.settings.sort_by_type)
                .label(t.sort_by_type)
                .text_size(13)
                .on_toggle(Message::SortToggled),
            row![
                checkbox(self.settings.torrent_incoming)
                    .label(t.torrent_incoming)
                    .text_size(13)
                    .on_toggle(Message::IncomingToggled),
                space::horizontal(),
                text(t.torrent_port).size(13),
                text_input(t.automatic, &self.torrent_port)
                    .on_input(Message::TorrentPortChanged)
                    .size(13)
                    .width(60),
            ]
            .spacing(8)
            .align_y(Center),
            row![
                checkbox(self.settings.seed)
                    .label(t.seed_after)
                    .text_size(13)
                    .on_toggle(Message::SeedToggled),
                space::horizontal(),
                text(t.seed_until).size(13),
                text_input(t.no_limit, &self.seed_ratio)
                    .on_input(Message::SeedRatioChanged)
                    .size(13)
                    .width(60),
                text("%").size(13),
            ]
            .spacing(8)
            .align_y(Center),
            checkbox(self.settings.offer_extract)
                .label(t.extract_always_offer)
                .text_size(13)
                .on_toggle(Message::OfferExtractToggled),
        ]
        .spacing(12)
        // Leaves room for the scroll bar.
        .padding(Padding::ZERO.right(14));
        column![
            text(t.options).size(16),
            // The buttons below must stay within reach in the usual window.
            container(scrollable(settings)).max_height(550),
            row![
                checkbox(self.settings.dark)
                    .label(t.dark_theme)
                    .text_size(13)
                    .on_toggle(Message::DarkToggled),
                space::horizontal(),
                close_button(t)
            ]
            .align_y(Center),
        ]
        .spacing(12)
        .into()
    }
}

/// Asks whether a newer version was published.
fn check_for_update(asked: bool) -> Task<Message> {
    let check = async {
        let client = dm_core::default_client().map_err(|error| error.to_string())?;
        dm_core::check_update(&client, &dm_core::update_url(), env!("CARGO_PKG_VERSION"))
            .await
            .map_err(|error| error.to_string())
    };
    Task::perform(check, move |outcome| Message::UpdateChecked(outcome, asked))
}

/// Downloads the installer of an update next to the app's data.
async fn fetch_installer(
    installer: dm_core::Installer,
    progress: Arc<dm_core::Progress>,
) -> Result<PathBuf, String> {
    let dir = dm_core::data_dir().join("updates");
    // Whatever an earlier attempt left would be taken for the file itself.
    let _ = std::fs::remove_dir_all(&dir);
    let mut options = dm_core::DownloadOptions::new(installer.url, dir);
    options.file_name = Some(installer.file_name);
    options.sha256 = installer.sha256;
    let client = dm_core::default_client().map_err(|error| error.to_string())?;
    dm_core::download(
        &client,
        &options,
        progress,
        dm_core::CancellationToken::new(),
    )
    .await
    .map_err(|error| error.to_string())
}

/// A list of commands, the ones that cannot run now greyed out.
fn menu_panel(entries: &[Option<(String, Action, bool)>]) -> Element<'static, Message> {
    let entries = entries.iter().map(|entry| match entry {
        None => container(rule::horizontal(1)).padding([4, 0]).into(),
        Some((label, action, enabled)) => button(text(label.clone()).size(13))
            .on_press_maybe(enabled.then_some(Message::Do(*action)))
            .style(flat_button(false))
            .padding([5, 12])
            .width(Fill)
            .into(),
    });
    container(column(entries))
        .width(MENU_WIDTH)
        .padding(4)
        .style(panel_style)
        .into()
}

fn about_dialog(t: &'static Text) -> Element<'static, Message> {
    column![
        text(format!("{APP_NAME} {}", env!("CARGO_PKG_VERSION"))).size(16),
        text(t.about_text).size(13),
        row![space::horizontal(), close_button(t)],
    ]
    .spacing(12)
    .into()
}

fn close_button(t: &'static Text) -> Element<'static, Message> {
    button(text(t.close).size(13))
        .on_press(Message::CloseDialog)
        .padding([6, 16])
        .into()
}

/// Centres `content` over a dimmed page that no longer receives clicks.
fn modal<'a>(content: Element<'a, Message>) -> Element<'a, Message> {
    let dialog = container(content).width(480).padding(20).style(panel_style);
    let dim = |_: &Theme| container::background(Color::from_rgba(0.0, 0.0, 0.0, 0.4));
    opaque(mouse_area(center(opaque(dialog)).style(dim)).on_press(Message::CloseDialog))
}

/// One line of the table, header included, so the columns always line up.
fn table_row<'a>(name: String, cells: Vec<(String, f32)>) -> Element<'a, Message> {
    let cell = |content: String| text(content).size(13).wrapping(text::Wrapping::None);
    let name = container(cell(name)).width(Fill).clip(true);
    let cells = cells
        .into_iter()
        .map(|(content, width)| container(cell(content)).width(width).clip(true).into());
    row![name].extend(cells).spacing(8).into()
}

/// Whether two addresses name the same thing: what follows a `#` only
/// matters to a browser.
fn same_address(known: &str, typed: &str) -> bool {
    let plain = |url: &str| {
        let url = url.trim();
        match url.starts_with("magnet:") {
            true => url.to_owned(),
            false => url.split('#').next().unwrap_or_default().to_owned(),
        }
    };
    plain(known) == plain(typed)
}

fn finished_ids(items: &[DownloadInfo]) -> std::collections::HashSet<i64> {
    let finished = items.iter().filter(|item| item.status == Status::Completed);
    finished.map(|item| item.id).collect()
}

/// A finished download that is an archive still on the disk.
fn is_finished_archive(item: &DownloadInfo) -> bool {
    let archive = item.path.as_ref().filter(|path| dm_core::is_archive(path));
    item.status == Status::Completed && archive.is_some_and(|path| path.is_file())
}

fn status_cell(item: &DownloadInfo, t: &Text) -> String {
    match (item.status, item.total) {
        (Status::Completed, _) if item.seeding => t.sharing.to_owned(),
        (Status::Completed, _) => t.done.to_owned(),
        (Status::Failed, _) => t.failed.to_owned(),
        (Status::Queued, _) => t.waiting.to_owned(),
        (Status::Paused, _) => t.paused.to_owned(),
        (Status::Running, Some(total)) if total > 0 => {
            format!("{:.1} %", item.downloaded as f64 * 100.0 / total as f64)
        }
        (Status::Running, _) => format_bytes(item.downloaded, &t.units),
    }
}

fn time_left_cell(item: &DownloadInfo) -> String {
    match item.total {
        Some(total) if item.status == Status::Running && item.speed > 0 => {
            format_duration(total.saturating_sub(item.downloaded) / item.speed)
        }
        _ => String::new(),
    }
}

fn rate_cell(item: &DownloadInfo, t: &Text) -> String {
    if item.status == Status::Running && item.speed > 0 {
        format!("{}/s", format_bytes(item.speed, &t.units))
    } else {
        String::new()
    }
}

fn format_bytes(bytes: u64, units: &[&str; 5]) -> String {
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    match unit {
        0 => format!("{bytes} {}", units[0]),
        _ => format!("{value:.1} {}", units[unit]),
    }
}

fn format_duration(seconds: u64) -> String {
    match seconds {
        s if s >= 3600 => format!("{} h {:02} min", s / 3600, s % 3600 / 60),
        s if s >= 60 => format!("{} min {:02} s", s / 60, s % 60),
        s => format!("{s} s"),
    }
}

// ----- styles ----------------------------------------------------------------

/// Menu titles, menu entries, toolbar buttons, categories and table rows: no
/// frame, a tint under the pointer, the accent colour when `active`.
fn flat_button(active: bool) -> impl Fn(&Theme, button::Status) -> button::Style {
    move |theme, status| {
        let palette = theme.extended_palette();
        let (background, text_color) = match status {
            _ if active => (Some(palette.primary.weak.color), palette.primary.weak.text),
            button::Status::Hovered | button::Status::Pressed => (
                Some(palette.background.weak.color),
                palette.background.weak.text,
            ),
            button::Status::Disabled => (None, palette.background.strong.color),
            button::Status::Active => (None, palette.background.base.text),
        };
        button::Style {
            background: background.map(Into::into),
            text_color,
            ..button::Style::default()
        }
    }
}

fn bar_style(theme: &Theme) -> container::Style {
    container::background(theme.extended_palette().background.weakest.color)
}

fn panel_style(theme: &Theme) -> container::Style {
    let palette = theme.extended_palette();
    container::Style {
        background: Some(palette.background.base.color.into()),
        border: iced::Border {
            color: palette.background.strong.color,
            width: 1.0,
            radius: 4.0.into(),
        },
        shadow: iced::Shadow {
            color: Color::from_rgba(0.0, 0.0, 0.0, 0.25),
            offset: iced::Vector::new(0.0, 3.0),
            blur_radius: 12.0,
        },
        ..container::Style::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, status: Status) -> DownloadInfo {
        DownloadInfo {
            id: 1,
            url: String::new(),
            name: name.to_owned(),
            dir: PathBuf::new(),
            status,
            downloaded: 1024 * 1024,
            total: Some(11 * 1024 * 1024),
            speed: 1024 * 1024,
            upload_speed: 0,
            seeding: false,
            queue: 0,
            error: None,
            path: None,
            mirrors: Vec::new(),
            sources: Vec::new(),
        }
    }

    #[test]
    fn encodes_credentials_and_recognises_links() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(
            base64(b"Aladdin:open sesame"),
            "QWxhZGRpbjpvcGVuIHNlc2FtZQ=="
        );
        assert!(is_link("https://example.org/a.zip"));
        assert!(!is_link("see https://example.org"));
        assert!(!is_link("https://example.org/a b"));
        assert!(is_link("ftp://example.org/a"));
        assert!(!is_link("file:///etc/passwd"));
        assert!(is_link(
            "magnet:?xt=urn:btih:c12fe1c06bba254a9dc9f519b335aa7c1367a88a"
        ));
        assert!(is_link("ftps://example.org/a") && !is_link("magnet:"));
        assert_eq!(Hour::of(22 * 60).to_string(), "22:00");
        assert_eq!(Hour::ALL[23].minutes(), 23 * 60);
    }

    #[test]
    fn finds_links_in_dropped_files() {
        let shortcut = "[InternetShortcut]\r\nURL=https://example.org/a.zip\r\nIconIndex=0\r\n";
        assert_eq!(links_in(shortcut), ["https://example.org/a.zip"]);
        let webloc = "<plist><dict><key>URL</key><string>http://x.org/f.iso?a=1&amp;b=2</string></dict></plist>";
        assert_eq!(links_in(webloc), ["http://x.org/f.iso?a=1&b=2"]);
        let list = "first: https://a.org/1.bin\nftp://b.org/2.bin \"https://a.org/1.bin\"\nnothing here\nhttps://";
        assert_eq!(links_in(list), ["https://a.org/1.bin", "ftp://b.org/2.bin"]);
        assert!(links_in("no link, binary \0 junk").is_empty());
    }

    #[test]
    fn only_a_partial_choice_of_torrent_files_is_recorded() {
        let file = |name: &str| TorrentFile {
            name: name.into(),
            size: 1,
        };
        assert_eq!(chosen_files(None), None);
        let all = [(file("a"), true), (file("b"), true)];
        assert_eq!(chosen_files(Some(&all)), None);
        let some = [(file("a"), false), (file("b"), true), (file("c"), true)];
        assert_eq!(chosen_files(Some(&some)), Some(vec![1, 2]));
    }

    #[test]
    fn interface_elements_have_distinct_keys() {
        let mut keys: Vec<&str> = Column::ALL.map(Column::key).to_vec();
        keys.extend(Tool::ALL.map(Tool::key));
        keys.push(TOOL_LABELS);
        let count = keys.len();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), count);
        assert!(!shown_by_default(Column::Url.key()) && shown_by_default(Tool::AddUrl.key()));
    }

    #[test]
    fn formats_sizes_and_durations() {
        let (english, french) = (Language::English.text(), Language::French.text());
        assert_eq!(format_bytes(512, &english.units), "512 B");
        assert_eq!(format_bytes(1536, &english.units), "1.5 KB");
        assert_eq!(
            format_bytes(5 * 1024 * 1024 * 1024, &french.units),
            "5.0 Go"
        );
        assert_eq!(format_duration(42), "42 s");
        assert_eq!(format_duration(125), "2 min 05 s");
        assert_eq!(format_duration(3720), "1 h 02 min");
    }

    #[test]
    fn table_cells_describe_the_download() {
        let french = Language::French.text();
        let running = item("a.zip", Status::Running);
        assert_eq!(status_cell(&running, french), "9.1 %");
        assert_eq!(time_left_cell(&running), "10 s");
        assert_eq!(rate_cell(&running, french), "1.0 Mo/s");

        let paused = item("a.zip", Status::Paused);
        assert_eq!(status_cell(&paused, french), "En pause");
        assert_eq!(time_left_cell(&paused), "");
        assert_eq!(rate_cell(&paused, french), "");
        assert_eq!(
            status_cell(
                &DownloadInfo {
                    seeding: true,
                    ..item("a.zip", Status::Completed)
                },
                french
            ),
            "Partage"
        );
        assert_eq!(
            status_cell(&item("a.zip", Status::Completed), french),
            "Terminé"
        );
    }

    #[test]
    fn categories_sort_downloads_by_type_and_state() {
        let archive = item("Backup.ZIP", Status::Completed);
        let video = item("film.mkv", Status::Paused);
        let unknown = item("data", Status::Running);

        assert!(Category::Compressed.contains(&archive));
        assert!(!Category::Video.contains(&archive));
        assert!(Category::Video.contains(&video));
        for category in [Category::Compressed, Category::Documents, Category::Video] {
            assert!(!category.contains(&unknown));
        }
        assert!(Category::All.contains(&unknown));
        assert!(Category::Finished.contains(&archive) && !Category::Unfinished.contains(&archive));
        assert!(Category::Unfinished.contains(&video) && !Category::Finished.contains(&video));
    }

    /// The app over a queue of its own, driven by simulated clicks and keys.
    /// Nothing is ever downloaded: the main queue's hours are an empty window.
    struct Session {
        app: App,
        _runtime: tokio::runtime::Runtime,
        _dir: tempfile::TempDir,
    }

    type Simulated<'a> = iced_test::Simulator<'a, Message, Theme, iced::Renderer>;

    impl Session {
        fn new() -> Self {
            let runtime = tokio::runtime::Runtime::new().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let mut settings = Settings::with_dir(dir.path().join("saved"));
            settings.language = "en".to_owned();
            settings.schedule = Some(dm_core::Schedule { start: 0, stop: 0 });
            let manager = Manager::open(
                &dir.path().join("queue.db"),
                runtime.handle().clone(),
                settings,
            )
            .unwrap();
            Self {
                app: App::new(manager),
                _runtime: runtime,
                _dir: dir,
            }
        }

        /// Lets `act` use the window as it is now, then delivers what that
        /// produced, as the real event loop would.
        fn drive(&mut self, act: impl FnOnce(&mut Simulated<'_>)) {
            let mut window = iced_test::simulator(self.app.view());
            act(&mut window);
            let messages: Vec<Message> = window.into_messages().collect();
            for message in messages {
                let _ = self.app.update(message);
            }
            let _ = self.app.update(Message::Tick);
        }

        fn click(&mut self, label: &str) {
            self.drive(|window| {
                if let Err(error) = window.click(label) {
                    panic!("cannot click {label:?}: {error}");
                }
            });
        }

        /// Turns the wheel to the end of the list under the middle of the
        /// window, then clicks.
        fn scroll_and_click(&mut self, label: &str) {
            use iced::mouse::{Event, ScrollDelta};
            self.drive(|window| {
                window.point_at(iced::Point::new(512.0, 384.0));
                let delta = ScrollDelta::Pixels { x: 0.0, y: -5000.0 };
                window.simulate([iced::Event::Mouse(Event::WheelScrolled { delta })]);
                if let Err(error) = window.click(label) {
                    panic!("cannot click {label:?} after scrolling: {error}");
                }
            });
        }

        /// Types into the `nth` text field on screen, counted from 0.
        fn write(&mut self, nth: usize, typed: &str) {
            use iced_test::selector::{Candidate, Target};
            for letter in typed.chars() {
                self.drive(|window| {
                    let mut seen = 0;
                    let field = move |candidate: Candidate<'_>| {
                        let is_field = matches!(candidate, Candidate::TextInput { .. });
                        seen += usize::from(is_field);
                        (is_field && seen == nth + 1).then(|| Target::from(candidate))
                    };
                    window.click(field).expect("no such text field");
                    window.tap_key(iced::keyboard::key::Named::End);
                    window.typewrite(&letter.to_string());
                });
            }
        }

        fn shows(&self, label: &str) -> bool {
            iced_test::simulator(self.app.view()).find(label).is_ok()
        }

        fn list(&self) -> Vec<DownloadInfo> {
            self.app.manager.list()
        }
    }

    #[test]
    fn a_download_is_added_stopped_resumed_and_deleted_by_clicking() {
        let mut ui = Session::new();
        assert!(ui.shows("Nothing here. Use “Add URL” to start a download."));

        ui.click("Add URL");
        assert!(ui.shows("Address"));
        ui.write(0, "http://127.0.0.1:9/file.zip");
        ui.click("OK");
        assert!(!ui.shows("Address"), "the window stayed open");
        let list = ui.list();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].url, "http://127.0.0.1:9/file.zip");
        assert_eq!(list[0].status, Status::Queued);

        // A new download is the selected one; clicking a line selects it.
        ui.click("Add URL");
        ui.write(0, "http://127.0.0.1:9/other.iso");
        ui.click("OK");
        ui.click("file.zip");
        ui.click("Stop");
        let statuses = |ui: &Session| ui.list().iter().map(|d| d.status).collect::<Vec<_>>();
        assert_eq!(statuses(&ui), [Status::Paused, Status::Queued]);
        assert!(ui.shows("Paused"));
        ui.click("Resume");
        assert_eq!(statuses(&ui), [Status::Queued, Status::Queued]);
        ui.click("Delete");
        let left: Vec<String> = ui.list().into_iter().map(|d| d.name).collect();
        assert_eq!(left, ["other.iso"]);
        // Nothing is selected any more: the buttons do nothing.
        ui.click("Delete");
        assert_eq!(ui.list().len(), 1);
    }

    #[test]
    fn an_address_already_in_the_list_is_pointed_out_before_adding_it_again() {
        let mut ui = Session::new();
        ui.click("Add URL");
        ui.write(0, "http://127.0.0.1:9/file.zip");
        ui.click("OK");
        ui.click("Add URL");
        ui.write(0, "http://127.0.0.1:9/file.zip#top");
        ui.click("OK");
        assert!(ui.shows("Already in the list: file.zip (Waiting)"));
        assert_eq!(ui.list().len(), 1, "added without asking");

        // Showing it closes the window with that download selected.
        ui.click("Show it");
        assert!(!ui.shows("Address"));
        assert_eq!(ui.app.selected, Some(ui.list()[0].id));

        // Insisting downloads it a second time.
        ui.click("Add URL");
        ui.write(0, "http://127.0.0.1:9/file.zip");
        ui.click("OK");
        ui.click("Download again");
        assert_eq!(ui.list().len(), 2);
        assert!(same_address("magnet:?xt=a#b", " magnet:?xt=a#b"));
        assert!(!same_address("magnet:?xt=a#b", "magnet:?xt=a#c"));
    }

    #[test]
    fn a_finished_archive_is_offered_for_extraction_once() {
        let mut ui = Session::new();
        let dir = ui._dir.path().to_owned();
        let archive = dir.join("Photos.zip");
        std::fs::write(&archive, b"not really a zip").unwrap();
        let finished = |id, path: &std::path::Path| DownloadInfo {
            id,
            path: Some(path.to_owned()),
            ..item("x", Status::Completed)
        };
        assert!(is_finished_archive(&finished(1, &archive)));
        assert!(!is_finished_archive(&finished(1, &dir.join("gone.zip"))));
        assert!(!is_finished_archive(&finished(1, &dir.join("queue.db"))));
        assert!(!is_finished_archive(&DownloadInfo {
            status: Status::Running,
            ..finished(1, &archive)
        }));

        // The window with the offer: declining it and unticking the box.
        ui.app.offered = Some(1);
        ui.app.dialog = Some(Dialog::Extract);
        assert!(ui.shows("Archive downloaded"));
        ui.click("Offer to extract archives (ZIP, RAR, 7z) when they finish");
        assert!(!ui.app.manager.settings().offer_extract);
        ui.click("Close");
        assert!(!ui.shows("Archive downloaded"));

        // The menu entry is there, and does nothing without a finished archive.
        ui.click("File");
        assert!(ui.shows("Extract the archive"));
        ui.click("Extract the archive");
        assert!(!ui.app.extracting);
    }

    #[test]
    fn a_missing_program_is_named_in_the_offer_to_install_it() {
        let failed = |error: dm_core::Error, status| DownloadInfo {
            error: Some(error.to_string()),
            ..item("x", status)
        };
        let missing = dm_core::Error::YtDlpMissing;
        assert_eq!(
            missing_tool(&failed(missing, Status::Failed)),
            Some(Program::YtDlp)
        );
        let other = dm_core::Error::Truncated;
        assert_eq!(missing_tool(&failed(other, Status::Failed)), None);

        let mut ui = Session::new();
        for (program, title) in [
            (Program::YtDlp, "yt-dlp is needed"),
            (Program::Ffmpeg, "ffmpeg is needed"),
        ] {
            ui.app.dialog = Some(Dialog::MissingTool(program));
            assert!(ui.shows(title));
            if program.can_install() {
                assert!(ui.shows(&format!("Install {}", program.name())));
            }
            ui.click("Close");
            assert!(!ui.shows(title));
        }
    }

    #[test]
    fn a_bad_link_is_refused_and_cancel_closes_the_window() {
        let mut ui = Session::new();
        ui.click("Add URL");
        ui.write(0, "hello");
        ui.click("OK");
        assert!(ui.shows(ENGLISH_BAD_LINK));
        assert!(ui.list().is_empty());
        ui.click("Cancel");
        assert!(!ui.shows("Address"));
    }

    const ENGLISH_BAD_LINK: &str =
        "Enter a web, FTP or magnet link (http://, https://, ftp://, magnet:)";

    #[test]
    fn options_are_changed_by_clicking_and_typing() {
        let mut ui = Session::new();
        ui.click("Options");
        ui.scroll_and_click("BitTorrent: keep sharing when done");
        ui.scroll_and_click("BitTorrent: accept incoming connections");
        ui.click("Dark theme");
        let settings = ui.app.manager.settings();
        assert!(settings.seed && settings.torrent_incoming && settings.dark);
        assert!(settings.mirrors);
        ui.click("Use the mirrors servers announce");
        assert!(!ui.app.manager.settings().mirrors);

        // The speed limit is the first field, in kilobytes.
        ui.write(0, "250");
        assert_eq!(ui.app.manager.settings().speed_limit, 250 * 1024);

        ui.click("Close");
        assert!(!ui.shows("Dark theme"));
    }

    #[test]
    fn a_right_click_opens_the_menu_of_the_download_and_properties_shows_it() {
        let mut ui = Session::new();
        ui.click("Add URL");
        ui.write(0, "http://127.0.0.1:9/file.zip");
        ui.click("OK");
        let id = ui.list()[0].id;

        let _ = ui
            .app
            .update(Message::Cursor(iced::Point::new(120.0, 90.0)));
        let _ = ui.app.update(Message::ContextMenu(id));
        assert_eq!(ui.app.context, Some(iced::Point::new(120.0, 90.0)));
        assert!(ui.shows("Properties"));
        ui.click("Properties");
        assert_eq!(ui.app.context, None, "the menu stayed open");
        assert!(ui.shows("Saved as"));
        assert!(ui.shows("http://127.0.0.1:9/file.zip"));
        ui.click("Close");
        assert!(!ui.shows("Saved as"));
    }

    #[test]
    fn other_sources_are_added_found_and_removed_in_the_properties() {
        let mut ui = Session::new();
        ui.click("Add URL");
        ui.write(0, "http://127.0.0.1:9/file.zip");
        ui.click("OK");
        let _ = ui.app.update(Message::Do(Action::Properties));
        assert!(ui.shows("Sends the name of the file to duckduckgo.com"));
        ui.write(0, "ftp://a");
        ui.click("Add");
        assert!(ui.list()[0].mirrors.is_empty());
        assert!(ui.app.error.is_some());
        let _ = ui.app.update(Message::MirrorChanged(String::new()));
        ui.write(0, "http://127.0.0.1:9/b.zip");
        ui.click("Add");
        assert_eq!(ui.list()[0].mirrors, ["http://127.0.0.1:9/b.zip"]);
        assert!(ui.shows("to be checked"));

        // The search itself is not run here: only its outcome is delivered.
        let id = ui.list()[0].id;
        ui.app.searching = Some(CancellationToken::new());
        assert!(ui.shows("Searching…"));
        let copy = "https://example.org/file.zip".to_owned();
        let _ = ui
            .app
            .update(Message::CopiesFound(id, Ok(vec![copy.clone()])));
        ui.click("Use");
        assert_eq!(ui.list()[0].mirrors, ["http://127.0.0.1:9/b.zip", &copy]);
        assert!(!ui.shows("Use"));
        ui.click("✕");
        assert_eq!(ui.list()[0].mirrors, [copy]);
        ui.click("Close");

        // Late news from a search nobody waits for any more.
        let _ = ui.app.update(Message::CopiesFound(id, Ok(Vec::new())));
        assert!(ui.app.copies.is_none());
    }

    #[test]
    fn menus_open_their_windows_and_a_click_outside_closes_them() {
        let mut ui = Session::new();
        ui.click("Help");
        ui.click("About");
        assert!(ui.shows("A free, open-source download manager written in Rust."));
        // Outside the window, on the dimmed background.
        ui.drive(|window| {
            window.point_at(iced::Point::new(5.0, 5.0));
            window.simulate(iced_test::simulator::click());
        });
        assert!(!ui.shows("A free, open-source download manager written in Rust."));

        ui.click("Downloads");
        ui.click("Queues…");
        ui.click("New queue");
        assert_eq!(ui.app.manager.settings().queues.len(), 1);
        ui.click("Close");

        ui.click("Help");
        ui.click("Browser integration…");
        assert!(ui.shows("Connect the browsers"));
        ui.click("Close");
    }

    #[test]
    fn an_update_is_announced_and_the_startup_check_can_be_turned_off() {
        let mut ui = Session::new();
        ui.click("Help");
        ui.click("Check for updates…");
        assert!(ui.shows("Looking for a newer version…"));

        let update = dm_core::Update {
            version: "9.0.0".to_owned(),
            page: "https://example.org/releases".to_owned(),
            installer: Some(dm_core::Installer {
                url: "https://example.org/setup.exe".to_owned(),
                file_name: "setup.exe".to_owned(),
                sha256: None,
            }),
        };
        let _ = ui
            .app
            .update(Message::UpdateChecked(Ok(Some(update)), true));
        assert!(ui.shows("Download and install") && ui.shows("Open the download page"));

        ui.click("Look for updates when the app starts");
        assert!(!ui.app.manager.settings().check_updates);

        let _ = ui.app.update(Message::UpdateChecked(Ok(None), true));
        assert!(ui.shows(&format!(
            "You have the latest version ({})",
            env!("CARGO_PKG_VERSION")
        )));
        ui.click("Close");
        assert!(!ui.shows("Updates"));
    }
}
