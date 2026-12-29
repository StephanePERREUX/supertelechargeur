//! Videos given by the address of their YouTube page. Finding the streams
//! behind such a page changes too often to be done here: it is the job of the
//! yt-dlp program, which this module drives. ffmpeg then joins the sound and
//! the picture, which YouTube serves separately.
//!
//! The download's extra headers are not used: they are meant for the site of
//! a plain file, and yt-dlp talks to several.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use reqwest::Url;
use serde::Deserialize;
use tokio::fs;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::engine::{self, DownloadOptions, Error, Progress, Result, State};
use crate::tool::{self, Tool};
use crate::{filename, hls};

/// Marks our lines in the output of yt-dlp.
const PROGRESS_MARK: &str = "progress ";
/// Name of the finished video in the working folder, without its extension.
const WORK_NAME: &str = "video";
const DESCRIPTION: &str = "description.json";

/// Whether `url` is the page of one YouTube video (or Short).
pub(crate) fn is_video_page(url: &str) -> bool {
    let Ok(url) = Url::parse(url.trim()) else {
        return false;
    };
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    let host = url.host_str().unwrap_or_default();
    let mut parts = url.path().split('/').filter(|part| !part.is_empty());
    let (first, second) = (parts.next(), parts.next());
    match host.strip_prefix("www.").unwrap_or(host) {
        "youtu.be" => first.is_some(),
        "youtube.com" | "m.youtube.com" | "music.youtube.com" | "youtube-nocookie.com" => {
            match first {
                Some("watch") => url.query_pairs().any(|(k, v)| k == "v" && !v.is_empty()),
                Some("shorts" | "live" | "embed" | "v") => second.is_some(),
                _ => false,
            }
        }
        _ => false,
    }
}

/// What yt-dlp says of a video.
#[derive(Debug, Deserialize)]
struct Description {
    title: Option<String>,
    ext: Option<String>,
    is_live: Option<bool>,
    /// The tracks to join, when there are several.
    #[serde(default)]
    requested_formats: Vec<Size>,
    #[serde(flatten)]
    size: Size,
}

#[derive(Debug, Deserialize)]
struct Size {
    filesize: Option<f64>,
    filesize_approx: Option<f64>,
}

impl Size {
    fn bytes(&self) -> Option<u64> {
        self.filesize.or(self.filesize_approx).map(|n| n as u64)
    }
}

impl Description {
    fn total(&self) -> Option<u64> {
        match self.requested_formats.is_empty() {
            true => self.size.bytes(),
            false => self.requested_formats.iter().map(Size::bytes).sum(),
        }
    }

    /// The name of the file: the one asked for, else the title.
    fn file_name(&self, asked: Option<&str>) -> String {
        let extension = self.ext.as_deref().unwrap_or("mp4");
        let name = asked.or(self.title.as_deref()).unwrap_or_default();
        // A title is not a path: "AC/DC" is all of it.
        let name = filename::sanitize(&name.replace(['/', '\\'], "_"));
        match Path::new(&name).extension() {
            Some(found) if found.eq_ignore_ascii_case(extension) => name,
            _ => format!("{name}.{extension}"),
        }
    }
}

/// Track and bytes received, from a line asked for with `--progress-template`.
fn parse_progress(line: &str) -> Option<(&str, u64)> {
    let (track, bytes) = line.trim().strip_prefix(PROGRESS_MARK)?.split_once(' ')?;
    Some((track, bytes.parse::<f64>().ok()? as u64))
}

fn command(ytdlp: &Path, ffmpeg: &Path, opts: &DownloadOptions) -> Command {
    let mut command = tool::command(ytdlp);
    command
        // The user's own yt-dlp settings could send the file elsewhere.
        .args(["--ignore-config", "--no-playlist", "--encoding", "utf-8"])
        // YouTube takes a JavaScript engine: Deno is used by default.
        .args(["--js-runtimes", "node"])
        // The best picture, in the most widely readable format it exists in.
        .args(["--format", "bv*+ba/b"])
        .args(["--format-sort", "res,fps,vcodec:h264,acodec:aac"])
        .args(["--merge-output-format", "mp4"]);
    let folder = |program: &Path| {
        let folder = program.parent().filter(|p| !p.as_os_str().is_empty());
        folder.map(Path::to_owned)
    };
    // Found on the PATH otherwise, where yt-dlp looks too.
    if folder(ffmpeg).is_some() {
        command.arg("--ffmpeg-location").arg(ffmpeg);
    }
    // The JavaScript engine may have been installed along with yt-dlp, since
    // this program started: next to it, or in a folder added to the PATH.
    let path = tool::search_path();
    let folders = folder(ytdlp)
        .into_iter()
        .chain(std::env::split_paths(&path));
    if let Ok(path) = std::env::join_paths(folders) {
        command.env("PATH", path);
    }
    if !opts.proxy.trim().is_empty() {
        command.args(["--proxy", opts.proxy.trim()]);
    }
    command
}

pub(crate) async fn download(
    opts: &DownloadOptions,
    progress: &Arc<Progress>,
    cancel: &CancellationToken,
) -> Result<PathBuf> {
    let ytdlp = Tool::YtDlp.locate().await?;
    let ffmpeg = Tool::Ffmpeg.locate().await?;

    let mut describe = command(&ytdlp, &ffmpeg, opts);
    describe.args(["--dump-single-json", "--", opts.url.trim()]);
    let mut json = String::new();
    Tool::YtDlp
        .run(describe, cancel, |line| json.push_str(line))
        .await?;
    let video: Description =
        serde_json::from_str(&json).map_err(|e| Error::Stream(e.to_string()))?;
    if video.is_live == Some(true) {
        return Err(Error::Stream("it is a live broadcast".into()));
    }

    fs::create_dir_all(&opts.dir).await?;
    let wanted = opts.dir.join(video.file_name(opts.file_name.as_deref()));
    let (target, _claim, _) = engine::choose_target(&wanted, &opts.url, None, &None);
    if let Some(total) = video.total() {
        progress.set_total(total);
    }
    progress.set_path(&target);
    State::marker(&opts.url).save(&target).await?;
    // yt-dlp works in a folder of its own, under fixed names, and picks up
    // there what an interrupted attempt left.
    let work = hls::parts_dir(&target);
    fs::create_dir_all(&work).await?;
    fs::write(work.join(DESCRIPTION), &json).await?;

    let mut fetch = command(&ytdlp, &ffmpeg, opts);
    fetch
        .current_dir(std::path::absolute(&work)?)
        .args(["--load-info-json", DESCRIPTION])
        .args(["--output", &format!("{WORK_NAME}.%(ext)s")])
        .args(["--continue", "--newline", "--progress"])
        .arg("--progress-template")
        .arg(format!(
            "download:{PROGRESS_MARK}%(info.format_id)s %(progress.downloaded_bytes)s"
        ))
        .args(["--retries", &opts.max_retries.to_string()])
        .args([
            "--concurrent-fragments",
            &opts.connections.clamp(1, 32).to_string(),
        ]);
    // yt-dlp does its own counting: the cap is the one set when it starts,
    // and is not shared with the other downloads.
    if let Some(rate) = opts.limiter.as_ref().map(|l| l.rate()).filter(|&r| r > 0) {
        fetch.args(["--limit-rate", &rate.to_string()]);
    }
    let mut tracks: HashMap<String, u64> = HashMap::new();
    Tool::YtDlp
        .run(fetch, cancel, |line| {
            if let Some((track, bytes)) = parse_progress(line) {
                tracks.insert(track.to_owned(), bytes);
                progress.set_downloaded(tracks.values().sum());
            }
        })
        .await?;

    let finished = finished_file(&work).await?;
    let size = fs::metadata(&finished).await?.len();
    fs::rename(&finished, &target).await?;
    progress.set_downloaded(size);
    progress.set_total(size);
    let _ = fs::remove_dir_all(&work).await;
    let _ = fs::remove_file(engine::state_path(&target)).await;
    Ok(target)
}

async fn finished_file(work: &Path) -> Result<PathBuf> {
    let mut files = fs::read_dir(work).await?;
    while let Some(file) = files.next_entry().await? {
        let path = file.path();
        if path.file_stem().is_some_and(|stem| stem == WORK_NAME)
            && path.extension().is_some_and(|e| e != "part" && e != "ytdl")
        {
            return Ok(path);
        }
    }
    Err(Error::Stream("yt-dlp left no video".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_video_pages() {
        for url in [
            "https://www.youtube.com/shorts/I0G7fsrbAKw",
            "https://www.youtube.com/watch?v=I0G7fsrbAKw&list=PL1&t=3s",
            "http://youtube.com/watch?app=desktop&v=I0G7fsrbAKw",
            "https://m.youtube.com/live/I0G7fsrbAKw?si=x",
            "https://youtu.be/I0G7fsrbAKw?t=1",
            " https://www.youtube-nocookie.com/embed/I0G7fsrbAKw ",
        ] {
            assert!(is_video_page(url), "{url}");
        }
        for url in [
            "https://www.youtube.com/",
            "https://www.youtube.com/watch",
            "https://www.youtube.com/shorts/",
            "https://www.youtube.com/@someone",
            "https://www.youtube.com/playlist?list=PL1",
            "https://youtu.be/",
            "https://notyoutube.com/watch?v=I0G7fsrbAKw",
            "https://x.org/?u=https://youtu.be/I0G7fsrbAKw",
            "ftp://youtube.com/watch?v=I0G7fsrbAKw",
            "magnet:?xt=urn:btih:x",
        ] {
            assert!(!is_video_page(url), "{url}");
        }
    }

    #[test]
    fn reads_descriptions() {
        let read = |json| serde_json::from_str::<Description>(json).unwrap();
        let video = read(
            r#"{"title": "AC/DC: v1.2", "ext": "mp4", "is_live": false, "filesize_approx": 7,
                "requested_formats": [{"filesize": 100}, {"filesize": null, "filesize_approx": 20.5}]}"#,
        );
        assert_eq!(video.total(), Some(120));
        assert_eq!(video.file_name(None), "AC_DC_ v1.2.mp4");
        assert_eq!(video.file_name(Some("mine")), "mine.mp4");
        assert_eq!(video.file_name(Some("mine.MP4")), "mine.MP4");

        // One size unknown: better none than a wrong one.
        let video = read(r#"{"requested_formats": [{"filesize": 100}, {}]}"#);
        assert_eq!(video.total(), None);
        assert_eq!(video.file_name(None), "download.mp4");
        assert_eq!(read(r#"{"filesize": 5, "ext": "webm"}"#).total(), Some(5));
    }

    #[test]
    fn reads_progress_lines() {
        assert_eq!(parse_progress("progress 137 1024"), Some(("137", 1024)));
        assert_eq!(parse_progress("progress 140-1 10.0\r"), Some(("140-1", 10)));
        assert_eq!(parse_progress("progress 137 NA"), None);
        assert_eq!(parse_progress("[Merger] Merging formats"), None);
    }
}
