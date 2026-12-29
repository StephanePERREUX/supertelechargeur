//! The free programs this one calls on for videos. They are optional:
//! without them the videos concerned are refused with an error that a
//! front-end can turn into an offer to install the program.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

use crate::engine::{Error, Result};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    /// Joins sound and picture, and reads DASH manifests.
    Ffmpeg,
    /// Finds the video behind a YouTube page.
    YtDlp,
}

impl Tool {
    pub const ALL: [Tool; 2] = [Tool::Ffmpeg, Tool::YtDlp];

    pub fn name(self) -> &'static str {
        match self {
            Tool::Ffmpeg => "ffmpeg",
            Tool::YtDlp => "yt-dlp",
        }
    }

    fn missing(self) -> Error {
        match self {
            Tool::Ffmpeg => Error::FfmpegMissing,
            Tool::YtDlp => Error::YtDlpMissing,
        }
    }

    /// The program that has to be installed, when that is what a failed
    /// download's message says.
    pub fn missing_in(message: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|tool| message == tool.missing().to_string())
    }

    /// Finds a working copy: the one named by `SUPERTELECHARGEUR_FFMPEG` or
    /// `SUPERTELECHARGEUR_YTDLP` if that is set (and no other), else one next
    /// to this program, on the PATH, or where winget puts it. This runs the
    /// program, so it takes a moment.
    pub fn find(self) -> Option<PathBuf> {
        let (variable, version) = match self {
            Tool::Ffmpeg => ("SUPERTELECHARGEUR_FFMPEG", "-version"),
            Tool::YtDlp => ("SUPERTELECHARGEUR_YTDLP", "--version"),
        };
        let mut candidates = Vec::new();
        if let Some(chosen) = std::env::var_os(variable) {
            candidates.push(PathBuf::from(chosen));
        } else {
            let name = format!("{}{}", self.name(), std::env::consts::EXE_SUFFIX);
            if let Ok(me) = std::env::current_exe() {
                candidates.push(me.with_file_name(&name));
            }
            candidates.push(PathBuf::from(self.name()));
            // Per user, or for the whole machine.
            if cfg!(windows) {
                for (variable, folder) in [
                    ("LOCALAPPDATA", r"Microsoft\WinGet\Links"),
                    ("ProgramFiles", r"WinGet\Links"),
                ] {
                    if let Some(root) = std::env::var_os(variable) {
                        candidates.push(PathBuf::from(root).join(folder).join(&name));
                    }
                }
                // Winget only fills those folders when it may create links;
                // otherwise it adds the program's own folder to the PATH.
                let folders = std::env::split_paths(&search_path()).collect::<Vec<_>>();
                let found = folders.into_iter().map(|folder| folder.join(&name));
                candidates.extend(found.filter(|program| program.is_file()));
            }
        }
        candidates.into_iter().find(|candidate| {
            let mut probe = std::process::Command::new(candidate);
            probe
                .arg(version)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                probe.creation_flags(CREATE_NO_WINDOW);
            }
            probe.status().is_ok_and(|status| status.success())
        })
    }

    pub(crate) async fn locate(self) -> Result<PathBuf> {
        tokio::task::spawn_blocking(move || self.find())
            .await?
            .ok_or(self.missing())
    }

    /// Whether [`Tool::install`] knows how to install it on this system.
    pub fn can_install(self) -> bool {
        cfg!(any(windows, target_os = "macos"))
    }

    /// Installs it with the system's package manager (winget on Windows,
    /// Homebrew on macOS), showing its progress in a console window, and
    /// reports whether it can be used afterwards. This blocks until it is
    /// over.
    pub fn install(self) -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
            let package = match self {
                Tool::Ffmpeg => "Gyan.FFmpeg",
                Tool::YtDlp => "yt-dlp.yt-dlp",
            };
            let _ = std::process::Command::new("winget")
                .args(["install", "--id", package, "--exact"])
                .args(["--accept-source-agreements", "--accept-package-agreements"])
                .creation_flags(CREATE_NEW_CONSOLE)
                .status();
        }
        #[cfg(target_os = "macos")]
        {
            let _ = std::process::Command::new("brew")
                .args(["install", self.name()])
                .status();
        }
        self.find().is_some()
    }

    /// Runs `command`, a call to this program, to the end, handing each line
    /// of its standard output to `on_line`. Cancelling stops it.
    pub(crate) async fn run(
        self,
        mut command: Command,
        cancel: &CancellationToken,
        mut on_line: impl FnMut(&str),
    ) -> Result<()> {
        let mut child = command.spawn()?;
        let stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let errors = tokio::spawn(async move {
            let mut text = Vec::new();
            let _ = stderr.read_to_end(&mut text).await;
            String::from_utf8_lossy(&text).into_owned()
        });
        let mut lines = BufReader::new(stdout).lines();
        loop {
            tokio::select! {
                _ = cancel.cancelled() => {
                    stop(&mut child).await;
                    return Err(Error::Cancelled);
                }
                line = lines.next_line() => match line? {
                    Some(line) => on_line(&line),
                    None => break,
                },
            }
        }
        let status = tokio::select! {
            _ = cancel.cancelled() => {
                stop(&mut child).await;
                return Err(Error::Cancelled);
            }
            status = child.wait() => status?,
        };
        if status.success() {
            return Ok(());
        }
        let errors = errors.await.unwrap_or_default();
        Err(Error::Stream(format!(
            "{} failed: {}",
            self.name(),
            reason(&errors).unwrap_or("no explanation given")
        )))
    }
}

/// The PATH as it is now: on Windows, a running program keeps the one it was
/// started with, which knows nothing of what was installed since.
pub(crate) fn search_path() -> OsString {
    #[allow(unused_mut)]
    let mut path = std::env::var_os("PATH").unwrap_or_default();
    #[cfg(windows)]
    for (root, key) in [
        (windows_registry::CURRENT_USER, "Environment"),
        (
            windows_registry::LOCAL_MACHINE,
            r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
        ),
    ] {
        if let Ok(current) = root.open(key).and_then(|key| key.get_string("Path")) {
            path.push(";");
            path.push(expand(&current, |name| std::env::var(name).ok()));
        }
    }
    path
}

/// Replaces `%NAME%` by the value of the variable, where there is one.
#[cfg(windows)]
fn expand(text: &str, value: impl Fn(&str) -> Option<String>) -> String {
    let mut expanded = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        expanded.push_str(before);
        match after.split_once('%') {
            Some((name, following)) if value(name).is_some() => {
                expanded.push_str(&value(name).unwrap_or_default());
                rest = following;
            }
            _ => {
                expanded.push('%');
                rest = after;
            }
        }
    }
    expanded + rest
}

/// The line that says what went wrong: the last one marked as an error, else
/// the last one.
fn reason(errors: &str) -> Option<&str> {
    let lines = || errors.lines().rev().map(str::trim);
    lines()
        .find_map(|line| line.strip_prefix("ERROR: "))
        .or_else(|| lines().find(|line| !line.is_empty()))
}

/// A command that never prompts, opens no window, and dies with us.
pub(crate) fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    // A group of its own, for `stop`.
    #[cfg(unix)]
    command.process_group(0);
    command
}

/// Ends a program along with those it started: yt-dlp is published as a
/// launcher whose child does the work, and would outlive it.
async fn stop(child: &mut Child) {
    if let Some(id) = child.id() {
        #[cfg(windows)]
        let mut killer = {
            let mut killer = Command::new("taskkill");
            killer.args(["/T", "/F", "/PID", &id.to_string()]);
            killer.creation_flags(CREATE_NO_WINDOW);
            killer
        };
        #[cfg(not(windows))]
        let mut killer = {
            let mut killer = Command::new("kill");
            killer.args(["-TERM", "--", &format!("-{id}")]);
            killer
        };
        let _ = killer
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
    let _ = child.kill().await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_programs_are_recognised_from_the_message() {
        for tool in Tool::ALL {
            assert_eq!(Tool::missing_in(&tool.missing().to_string()), Some(tool));
        }
        assert_eq!(Tool::missing_in("download cancelled"), None);
    }

    #[cfg(windows)]
    #[test]
    fn expands_variables() {
        let value = |name: &str| (name == "HOME").then(|| "C:\\me".to_owned());
        assert_eq!(expand(r"%HOME%\a;C:\b", value), r"C:\me\a;C:\b");
        assert_eq!(expand(r"%NO%\a;%HOME%;5%", value), r"%NO%\a;C:\me;5%");
    }

    #[test]
    fn finds_the_reason_of_a_failure() {
        let errors = "WARNING: old\nERROR: [youtube] x: Private video\nWARNING: bye\n\n";
        assert_eq!(reason(errors), Some("[youtube] x: Private video"));
        assert_eq!(reason("first\nlast\n\n"), Some("last"));
        assert_eq!(reason(" \n"), None);
    }
}
