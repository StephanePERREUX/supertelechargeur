// No console window behind the app on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod i18n;

use std::path::PathBuf;
use std::time::Duration;

use dm_core::{APP_NAME, DownloadInfo, Manager, NewDownload, Settings, Status};
use iced::widget::{
    button, column, container, pick_list, progress_bar, row, scrollable, space, text, text_input,
};
use iced::{Center, Element, Fill, Subscription, Task};

use i18n::{Language, Text};

const REFRESH: Duration = Duration::from_millis(500);
const CONCURRENT_CHOICES: [usize; 7] = [1, 2, 3, 4, 5, 6, 8];
const CONNECTION_CHOICES: [usize; 6] = [1, 2, 4, 8, 16, 32];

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
        move || App::new(manager.clone())
    };
    let outcome = iced::application(boot, App::update, App::view)
        .title(APP_NAME)
        .subscription(App::subscription)
        .window_size((920.0, 620.0))
        .run();

    // Save progress before leaving; unfinished downloads restart next launch.
    runtime.block_on(manager.shutdown());
    Ok(outcome?)
}

struct App {
    manager: Manager,
    items: Vec<DownloadInfo>,
    settings: Settings,
    language: Language,
    url: String,
    sha256: String,
    /// Speed limit as typed, in KB/s; empty means unlimited.
    limit: String,
    error: Option<String>,
}

#[derive(Debug, Clone)]
enum Message {
    Tick,
    UrlChanged(String),
    Sha256Changed(String),
    Add,
    Pause(i64),
    Resume(i64),
    Remove(i64),
    ShowFolder(i64),
    MaxConcurrent(usize),
    Connections(usize),
    LimitChanged(String),
    LanguagePicked(Language),
    Browse,
    FolderPicked(Option<PathBuf>),
}

impl App {
    fn new(manager: Manager) -> Self {
        let settings = manager.settings();
        let limit = match settings.speed_limit {
            0 => String::new(),
            bytes => (bytes / 1024).max(1).to_string(),
        };
        Self {
            items: manager.list(),
            language: Language::resolve(&settings.language),
            manager,
            settings,
            url: String::new(),
            sha256: String::new(),
            limit,
            error: None,
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        iced::time::every(REFRESH).map(|_| Message::Tick)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        let t = self.language.text();
        match message {
            // Downloads sent by the browser extension arrive through the database.
            Message::Tick => self.manager.poll_external(),
            Message::UrlChanged(url) => self.url = url,
            Message::Sha256Changed(sha256) => self.sha256 = sha256,
            Message::Add => self.add(),
            Message::Pause(id) => self.manager.pause(id),
            Message::Resume(id) => self.manager.resume(id),
            Message::Remove(id) => self.manager.remove(id),
            Message::ShowFolder(id) => {
                if let Some(item) = self.items.iter().find(|item| item.id == id) {
                    self.error = open::that(&item.dir)
                        .err()
                        .map(|e| format!("{}: {e}", t.cannot_open_folder));
                }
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
                self.error = None;
                self.settings.language = language.code().to_owned();
                self.manager.set_settings(self.settings.clone());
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
            Message::FolderPicked(None) => {}
        }
        self.items = self.manager.list();
        Task::none()
    }

    fn add(&mut self) {
        let t = self.language.text();
        let url = self.url.trim();
        let sha256 = self.sha256.trim();
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            self.error = Some(t.bad_link.into());
            return;
        }
        if !sha256.is_empty()
            && (sha256.len() != 64 || !sha256.chars().all(|c| c.is_ascii_hexdigit()))
        {
            self.error = Some(t.bad_sha256.into());
            return;
        }
        let request = NewDownload {
            url: url.to_owned(),
            dir: self.settings.download_dir.clone(),
            sha256: (!sha256.is_empty()).then(|| sha256.to_owned()),
            ..NewDownload::default()
        };
        match self.manager.add(request) {
            Ok(_) => {
                self.url.clear();
                self.sha256.clear();
                self.error = None;
            }
            Err(error) => self.error = Some(format!("{}: {error}", t.cannot_add)),
        }
    }

    fn view(&self) -> Element<'_, Message> {
        let t = self.language.text();
        let label = |content: &'static str| text(content).size(13);

        let add_bar = row![
            text_input(t.link_placeholder, &self.url)
                .on_input(Message::UrlChanged)
                .on_submit(Message::Add)
                .padding(10),
            text_input(t.sha256_placeholder, &self.sha256)
                .on_input(Message::Sha256Changed)
                .on_submit(Message::Add)
                .padding(10)
                .width(190),
            button(t.download).on_press(Message::Add).padding([10, 18]),
        ]
        .spacing(8);

        let folder = row![
            label(t.save_to),
            text(self.settings.download_dir.display().to_string())
                .size(13)
                .width(Fill),
            button(label(t.change))
                .on_press(Message::Browse)
                .style(button::secondary)
                .padding([4, 10]),
        ]
        .spacing(8)
        .align_y(Center);

        // Wraps onto a second line when a language makes the labels longer.
        let options = row![
            row![
                label(t.at_once),
                pick_list(
                    CONCURRENT_CHOICES,
                    Some(self.settings.max_concurrent),
                    Message::MaxConcurrent
                )
                .text_size(13),
            ]
            .spacing(8)
            .align_y(Center),
            row![
                label(t.connections),
                pick_list(
                    CONNECTION_CHOICES,
                    Some(self.settings.connections),
                    Message::Connections
                )
                .text_size(13),
            ]
            .spacing(8)
            .align_y(Center),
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
                label(t.language),
                pick_list(Language::ALL, Some(self.language), Message::LanguagePicked)
                    .text_size(13),
            ]
            .spacing(8)
            .align_y(Center),
        ]
        .spacing(24)
        .wrap();

        let list: Element<'_, Message> = if self.items.is_empty() {
            container(text(t.empty).style(text::secondary))
                .center(Fill)
                .into()
        } else {
            scrollable(column(self.items.iter().map(|item| item_view(item, t))).spacing(8))
                .height(Fill)
                .into()
        };

        let mut page = column![add_bar, folder, options].spacing(12).padding(16);
        if let Some(error) = &self.error {
            page = page.push(text(error).style(text::danger).size(13));
        }
        page.push(list).into()
    }
}

fn item_view<'a>(item: &'a DownloadInfo, t: &'static Text) -> Element<'a, Message> {
    let id = item.id;
    let small = |label: &'static str, message: Message| {
        button(text(label).size(13))
            .on_press(message)
            .style(button::secondary)
            .padding([4, 10])
    };
    let (status, action) = match item.status {
        Status::Queued => (t.waiting, small(t.pause, Message::Pause(id))),
        Status::Running => (t.downloading, small(t.pause, Message::Pause(id))),
        Status::Paused => (t.paused, small(t.resume, Message::Resume(id))),
        Status::Failed => (t.failed, small(t.retry, Message::Resume(id))),
        Status::Completed => (t.done, small(t.show_folder, Message::ShowFolder(id))),
    };
    let fraction = match (item.status, item.total) {
        (Status::Completed, _) => 1.0,
        (_, Some(total)) if total > 0 => item.downloaded as f32 / total as f32,
        _ => 0.0,
    };
    let bar_style = match item.status {
        Status::Completed => progress_bar::success,
        Status::Failed => progress_bar::danger,
        Status::Paused | Status::Queued => progress_bar::secondary,
        Status::Running => progress_bar::primary,
    };
    let detail = text(detail_line(item, t))
        .size(12)
        .style(match item.status {
            Status::Failed => text::danger,
            _ => text::secondary,
        });

    container(
        column![
            row![
                text(&item.name).size(15),
                space::horizontal(),
                text(status).size(13).style(text::secondary),
                action,
                small(t.remove, Message::Remove(id)),
            ]
            .spacing(8)
            .align_y(Center),
            progress_bar(0.0..=1.0, fraction).girth(6).style(bar_style),
            detail,
        ]
        .spacing(6),
    )
    .padding(12)
    .style(container::bordered_box)
    .into()
}

fn detail_line(item: &DownloadInfo, t: &Text) -> String {
    if let (Status::Failed, Some(error)) = (item.status, &item.error) {
        return error.clone();
    }
    let size = |bytes| format_bytes(bytes, &t.units);
    let mut line = match item.total {
        Some(total) if item.status == Status::Completed => size(total),
        Some(total) => format!("{} {} {}", size(item.downloaded), t.of, size(total)),
        None => size(item.downloaded),
    };
    if item.status == Status::Running && item.speed > 0 {
        line += &format!(" · {}/s", size(item.speed));
        if let Some(total) = item.total {
            let seconds = total.saturating_sub(item.downloaded) / item.speed;
            line += &format!(" · {} {}", format_duration(seconds), t.left);
        }
    }
    line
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

#[cfg(test)]
mod tests {
    use super::*;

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
    fn detail_line_follows_the_language() {
        let item = DownloadInfo {
            id: 1,
            url: String::new(),
            name: String::new(),
            dir: PathBuf::new(),
            status: Status::Running,
            downloaded: 1024 * 1024,
            total: Some(11 * 1024 * 1024),
            speed: 1024 * 1024,
            error: None,
            path: None,
        };
        assert_eq!(
            detail_line(&item, Language::English.text()),
            "1.0 MB of 11.0 MB · 1.0 MB/s · 10 s left"
        );
        assert_eq!(
            detail_line(&item, Language::French.text()),
            "1.0 Mo sur 11.0 Mo · 1.0 Mo/s · 10 s restantes"
        );
    }
}
