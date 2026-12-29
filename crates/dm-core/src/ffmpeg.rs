//! Calling the ffmpeg program, for what cannot reasonably be done here:
//! joining a sound track and a picture track into one file, and reading DASH
//! manifests.

use std::path::Path;

use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use crate::engine::Result;
use crate::tool::{self, Tool};

/// An ffmpeg invocation that never prompts, overwrites its output, and only
/// prints errors.
pub(crate) fn command(ffmpeg: &Path) -> Command {
    let mut command = tool::command(ffmpeg);
    command.args(["-y", "-nostdin", "-loglevel", "error"]);
    command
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
    Tool::Ffmpeg.run(command, cancel, |_| {}).await
}
