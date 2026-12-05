//! Calling the ffmpeg program, for what cannot reasonably be done here:
//! joining a sound track and a picture track into one file, and reading DASH
//! manifests. ffmpeg is optional: without it those videos are refused with
//! [`Error::FfmpegMissing`], which a front-end can turn into an offer to
//! install it.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::engine::{Error, Result};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Finds a working ffmpeg: the one named by `SUPERTELECHARGEUR_FFMPEG` if that is set
/// (and no other), else one next to this program, on the PATH, or where
/// winget puts it (a running app does not see PATH changes made after it
/// started). This runs the program, so it takes a moment.
pub fn find() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(chosen) = std::env::var_os("SUPERTELECHARGEUR_FFMPEG") {
        candidates.push(PathBuf::from(chosen));
    } else {
        let name = format!("ffmpeg{}", std::env::consts::EXE_SUFFIX);
        if let Ok(me) = std::env::current_exe() {
            candidates.push(me.with_file_name(&name));
        }
        candidates.push(PathBuf::from("ffmpeg"));
        // Where winget puts it, per user or for the whole machine: a
        // running app does not see PATH changes made after it started.
        if cfg!(windows) {
            for (variable, folder) in [
                ("LOCALAPPDATA", r"Microsoft\WinGet\Links"),
                ("ProgramFiles", r"WinGet\Links"),
            ] {
                if let Some(root) = std::env::var_os(variable) {
                    candidates.push(PathBuf::from(root).join(folder).join(&name));
                }
            }
        }
    }
    candidates.into_iter().find(|candidate| {
        let mut probe = std::process::Command::new(candidate);
        probe
            .arg("-version")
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

/// Whether [`install`] knows how to install ffmpeg on this system.
pub fn can_install() -> bool {
    cfg!(any(windows, target_os = "macos"))
}

/// Installs ffmpeg with the system's package manager (winget on Windows,
/// Homebrew on macOS), showing its progress in a console window, and reports
/// whether ffmpeg can be used afterwards. This blocks until it is over.
pub fn install() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        let _ = std::process::Command::new("winget")
            .args(["install", "--id", "Gyan.FFmpeg", "--exact"])
            .args(["--accept-source-agreements", "--accept-package-agreements"])
            .creation_flags(CREATE_NEW_CONSOLE)
            .status();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("brew")
            .args(["install", "ffmpeg"])
            .status();
    }
    find().is_some()
}

pub(crate) async fn locate() -> Result<PathBuf> {
    tokio::task::spawn_blocking(find)
        .await?
        .ok_or(Error::FfmpegMissing)
}

/// An ffmpeg invocation that never prompts, overwrites its output, only
/// prints errors, and dies with us.
pub(crate) fn command(ffmpeg: &Path) -> Command {
    let mut command = Command::new(ffmpeg);
    command
        .args(["-y", "-nostdin", "-loglevel", "error"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(CREATE_NO_WINDOW);
    command
}

/// Runs `command` to the end, handing each line of its standard output to
/// `on_line`. Cancelling kills it.
pub(crate) async fn run(
    mut command: Command,
    cancel: &CancellationToken,
    mut on_line: impl FnMut(&str),
) -> Result<()> {
    let mut child = command.spawn()?;
    let stdout = child.stdout.take().expect("stdout is piped");
    let mut stderr = child.stderr.take().expect("stderr is piped");
    let errors = tokio::spawn(async move {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text).await;
        text
    });
    let mut lines = BufReader::new(stdout).lines();
    loop {
        tokio::select! {
            _ = cancel.cancelled() => {
                let _ = child.kill().await;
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
            let _ = child.kill().await;
            return Err(Error::Cancelled);
        }
        status = child.wait() => status?,
    };
    if status.success() {
        return Ok(());
    }
    let errors = errors.await.unwrap_or_default();
    let reason = errors.lines().rev().find(|line| !line.trim().is_empty());
    Err(Error::Stream(format!(
        "ffmpeg failed: {}",
        reason.unwrap_or("no explanation given").trim()
    )))
}

/// Joins a picture track and a sound track into one MP4, without re-encoding.
pub(crate) async fn mux(
    ffmpeg: &Path,
    video: &Path,
    audio: &Path,
    output: &Path,
    cancel: &CancellationToken,
) -> Result<()> {
    let mut command = command(ffmpeg);
    command
        .arg("-i")
        .arg(video)
        .arg("-i")
        .arg(audio)
        .args(["-map", "0:v:0", "-map", "1:a:0", "-c", "copy", "-f", "mp4"])
        .arg(output);
    run(command, cancel, |_| {}).await
}
