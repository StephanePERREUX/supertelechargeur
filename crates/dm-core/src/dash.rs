//! DASH video (`.mpd` manifests). Reading a manifest and joining its tracks
//! is ffmpeg's job; this module drives it and reports its progress. Such a
//! download cannot be resumed: it starts again from the beginning.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use reqwest::{Client, Url};
use tokio::fs;
use tokio_util::sync::CancellationToken;

use crate::engine::{self, DownloadOptions, Error, Progress, Result, State};
use crate::filename;
use crate::tool::Tool;
use crate::{ffmpeg, hls};

pub(crate) fn is_manifest(url: &str, content_type: Option<&str>) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    path.to_ascii_lowercase().ends_with(".mpd")
        || content_type.is_some_and(|t| t.to_ascii_lowercase().contains("dash+xml"))
}

/// Seconds in an ISO 8601 duration such as `PT1H2M3.5S`.
fn parse_duration(text: &str) -> Option<f64> {
    let time = text.strip_prefix("PT")?;
    let mut seconds = 0.0;
    let mut number = String::new();
    for c in time.chars() {
        match c {
            '0'..='9' | '.' => number.push(c),
            'H' | 'M' | 'S' => {
                let value: f64 = number.parse().ok()?;
                seconds += value
                    * match c {
                        'H' => 3600.0,
                        'M' => 60.0,
                        _ => 1.0,
                    };
                number.clear();
            }
            _ => return None,
        }
    }
    number.is_empty().then_some(seconds)
}

/// The value of an XML attribute, wherever it first appears.
fn xml_attribute<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let start = xml.find(&format!("{name}=\""))? + name.len() + 2;
    let length = xml[start..].find('"')?;
    Some(&xml[start..start + length])
}

pub(crate) async fn download(
    client: &Client,
    opts: &DownloadOptions,
    progress: &Arc<Progress>,
    cancel: &CancellationToken,
) -> Result<PathBuf> {
    let ffmpeg = Tool::Ffmpeg.locate().await?;
    let url = Url::parse(&opts.url).map_err(|e| Error::Stream(e.to_string()))?;
    let fetcher = hls::Fetcher::new(client, opts, cancel);
    let manifest = String::from_utf8_lossy(&fetcher.get(&url).await?).into_owned();
    if xml_attribute(&manifest, "type") == Some("dynamic") {
        return Err(Error::Stream("it is a live broadcast".into()));
    }
    let duration = xml_attribute(&manifest, "mediaPresentationDuration").and_then(parse_duration);

    let stem = match &opts.file_name {
        Some(name) => name.clone(),
        None => filename::from_url(&url).unwrap_or_default(),
    };
    let name = Path::new(&filename::sanitize(&stem)).with_extension("mp4");
    fs::create_dir_all(&opts.dir).await?;
    let (target, _claim, _) = engine::choose_target(&opts.dir.join(name), &opts.url, None, &None);
    progress.set_path(&target);
    State::marker(&opts.url).save(&target).await?;
    let part = engine::part_path(&target);

    let mut command = ffmpeg::command(&ffmpeg);
    command.args(["-progress", "pipe:1"]);
    if !opts.headers.is_empty() {
        let headers: String = opts
            .headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect();
        command.args(["-headers", &headers]);
    }
    command
        // The best picture and the best sound; subtitles do not fit an MP4.
        .args(["-i", url.as_str(), "-sn", "-dn", "-c", "copy", "-f", "mp4"])
        .arg(&part);

    // ffmpeg reports how much it has written and how far into the video it
    // is; the final size is extrapolated from the two.
    let mut written = 0u64;
    let outcome = Tool::Ffmpeg
        .run(command, cancel, |line| {
            if let Some(size) = line.strip_prefix("total_size=") {
                written = size.trim().parse().unwrap_or(written);
                progress.set_downloaded(written);
            } else if let Some(position) = line.strip_prefix("out_time_us=")
                && let Some(duration) = duration
                && let Ok(position) = position.trim().parse::<f64>()
                && position > 0.0
            {
                let fraction = (position / 1e6 / duration).clamp(0.001, 1.0);
                progress.set_total((written as f64 / fraction) as u64);
            }
        })
        .await;

    if let Err(error) = outcome {
        engine::remove_partial(&target);
        return Err(error);
    }
    let size = fs::metadata(&part).await?.len();
    progress.set_downloaded(size);
    progress.set_total(size);
    fs::rename(&part, &target).await?;
    let _ = fs::remove_file(engine::state_path(&target)).await;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_manifests_and_durations() {
        assert!(is_manifest("https://x/v/manifest.MPD?t=1", None));
        assert!(is_manifest("https://x/v", Some("application/dash+xml")));
        assert!(!is_manifest("https://x/v.mp4", Some("video/mp4")));

        assert_eq!(parse_duration("PT1H2M3.5S"), Some(3723.5));
        assert_eq!(parse_duration("PT634.566S"), Some(634.566));
        assert_eq!(parse_duration("PT2M"), Some(120.0));
        assert_eq!(parse_duration("P1D"), None);
        assert_eq!(parse_duration("PT5"), None);

        let mpd = r#"<MPD type="static" mediaPresentationDuration="PT10S" minBufferTime="PT2S">"#;
        assert_eq!(xml_attribute(mpd, "type"), Some("static"));
        assert_eq!(
            xml_attribute(mpd, "mediaPresentationDuration"),
            Some("PT10S")
        );
        assert_eq!(xml_attribute(mpd, "missing"), None);
    }
}
