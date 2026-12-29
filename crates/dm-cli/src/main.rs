use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::Parser;
use dm_core::{
    CancellationToken, DownloadOptions, Error, GrabOptions, GrabProgress, Progress, RateLimiter,
};
use indicatif::{ProgressBar, ProgressStyle};

/// Fast, resumable downloads over parallel connections.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// URL to download
    url: String,
    /// Directory to save the file in
    #[arg(short = 'o', long, default_value = ".")]
    dir: PathBuf,
    /// File name (default: suggested by the server or the URL)
    #[arg(long)]
    name: Option<String>,
    /// Number of parallel connections
    #[arg(short = 'n', long, default_value_t = 8)]
    connections: usize,
    /// Extra request header, e.g. -H "Cookie: session=abc" (repeatable)
    #[arg(short = 'H', long = "header", value_parser = parse_header)]
    headers: Vec<(String, String)>,
    /// Expected SHA-256 of the file, checked once downloaded
    #[arg(long)]
    sha256: Option<String>,
    /// Another address of the same file, used along with the URL (repeatable)
    #[arg(long = "mirror")]
    mirrors: Vec<String>,
    /// Do not use the mirrors the server announces
    #[arg(long)]
    no_mirrors: bool,
    /// Speed limit in KB/s
    #[arg(long)]
    limit: Option<u64>,
    /// Treat the URL as a page: download the files its site links to
    #[arg(long)]
    grab: bool,
    /// With --grab: how many links away from the page to go
    #[arg(long, default_value_t = 1)]
    depth: u32,
    /// With --grab: only these file types, e.g. --ext pdf,zip
    #[arg(long, default_value = "")]
    ext: String,
}

fn parse_header(text: &str) -> Result<(String, String), String> {
    let (name, value) = text.split_once(':').ok_or("expected \"Name: value\"")?;
    Ok((name.trim().to_owned(), value.trim().to_owned()))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let mut opts = DownloadOptions::new(args.url, args.dir);
    opts.file_name = args.name;
    opts.connections = args.connections;
    opts.headers = args.headers;
    opts.sha256 = args.sha256;
    opts.mirrors = args.mirrors;
    opts.announced_mirrors = !args.no_mirrors;
    opts.limiter = args.limit.map(|kb| Arc::new(RateLimiter::new(kb * 1024)));

    let client = dm_core::default_client().context("cannot create the HTTP client")?;
    let cancel = CancellationToken::new();

    tokio::spawn({
        let cancel = cancel.clone();
        async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                cancel.cancel();
            }
        }
    });

    if !args.grab {
        return finish(fetch(&client, &opts, &cancel).await);
    }
    let mut site = GrabOptions::new(opts.url.clone());
    site.depth = args.depth;
    site.extensions = GrabOptions::parse_extensions(&args.ext);
    let files = match dm_core::grab(&client, &site, &GrabProgress::default(), &cancel).await {
        Ok(files) => files,
        Err(error) => return finish(Err(error)),
    };
    println!("{} file(s) found", files.len());
    // The name asked for can only be given to one file.
    opts.file_name = None;
    opts.mirrors.clear();
    for file in files {
        opts.url = file.url;
        finish(fetch(&client, &opts, &cancel).await)?;
    }
    Ok(())
}

/// Downloads one file, showing its progress.
async fn fetch(
    client: &dm_core::Client,
    opts: &DownloadOptions,
    cancel: &CancellationToken,
) -> Result<PathBuf, Error> {
    let progress = Arc::new(Progress::default());
    let bar = ProgressBar::no_length().with_style(
        ProgressStyle::with_template(
            "{bar:40.cyan/blue} {bytes}/{total_bytes}  {bytes_per_sec}  ETA {eta}",
        )
        .expect("valid template"),
    );
    let ticker = tokio::spawn({
        let (bar, progress) = (bar.clone(), progress.clone());
        async move {
            let mut tick = tokio::time::interval(Duration::from_millis(200));
            loop {
                tick.tick().await;
                if let Some(total) = progress.total() {
                    bar.set_length(total);
                }
                bar.set_position(progress.downloaded());
            }
        }
    });

    let result = dm_core::download(client, opts, progress, cancel.clone()).await;
    ticker.abort();
    bar.finish_and_clear();

    result
}

fn finish(result: Result<PathBuf, Error>) -> anyhow::Result<()> {
    match result {
        Ok(path) => {
            println!("Saved {}", path.display());
            Ok(())
        }
        Err(Error::Cancelled) => {
            eprintln!("Interrupted. Run the same command again to resume.");
            std::process::exit(130);
        }
        Err(error) => Err(error).context("download failed"),
    }
}
