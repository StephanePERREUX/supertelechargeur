//! YouTube videos, through yt-dlp. The second test needs the network, yt-dlp
//! and ffmpeg: `cargo test -p dm-core --test youtube -- --ignored`.

use std::sync::Arc;
use std::time::Duration;

use dm_core::{
    CancellationToken, DownloadOptions, Error, Progress, RateLimiter, Tool, default_client,
    download,
};

const VIDEO: &str = "https://www.youtube.com/shorts/I0G7fsrbAKw";

#[tokio::test]
async fn asks_for_ytdlp_when_it_is_missing() {
    // The only test of this program that runs by default, so nothing else
    // reads the environment meanwhile.
    unsafe { std::env::set_var("SUPERTELECHARGEUR_YTDLP", "no-such-ytdlp-anywhere") };
    let dir = tempfile::tempdir().unwrap();
    let opts = DownloadOptions::new(VIDEO, dir.path());
    let error = download(
        &default_client().unwrap(),
        &opts,
        Arc::default(),
        CancellationToken::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(Tool::missing_in(&error.to_string()), Some(Tool::YtDlp));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[tokio::test]
#[ignore = "downloads a real video"]
async fn stops_and_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let client = default_client().unwrap();
    let mut opts = DownloadOptions::new(VIDEO, dir.path());
    opts.limiter = Some(Arc::new(RateLimiter::new(2_000_000)));

    let progress = Arc::new(Progress::default());
    let cancel = CancellationToken::new();
    let first = tokio::spawn({
        let (client, opts) = (client.clone(), opts.clone());
        let (progress, cancel) = (progress.clone(), cancel.clone());
        async move { download(&client, &opts, progress, cancel).await }
    });
    while progress.downloaded() < 4_000_000 {
        assert!(!first.is_finished(), "ended too soon: {:?}", first.await);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    cancel.cancel();
    assert!(matches!(first.await.unwrap(), Err(Error::Cancelled)));

    // Nothing goes on writing once it has stopped.
    let target = progress.path().unwrap();
    let mut work = target.clone().into_os_string();
    work.push(".parts");
    let written = || -> u64 {
        let files = std::fs::read_dir(&work).unwrap();
        // Asked of each file: Windows lists outdated sizes for open ones.
        files
            .map(|f| std::fs::metadata(f.unwrap().path()).unwrap().len())
            .sum()
    };
    let before = written();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(written(), before);

    // The second attempt starts from there, and leaves only the video.
    opts.limiter = None;
    let progress = Arc::new(Progress::default());
    let watcher = tokio::spawn({
        let progress = progress.clone();
        async move {
            while progress.downloaded() == 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            progress.downloaded()
        }
    });
    let path = download(&client, &opts, progress.clone(), CancellationToken::new())
        .await
        .unwrap();
    assert!(watcher.await.unwrap() >= 4_000_000);
    assert_eq!(path, target);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_eq!(Some(progress.downloaded()), progress.total());
}
