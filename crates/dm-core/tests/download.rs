//! End-to-end tests of a single download.

mod common;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use common::{Config, payload, serve};
use dm_core::{
    CancellationToken, DownloadOptions, Error, Progress, RateLimiter, default_client, download,
};

async fn run(opts: &DownloadOptions) -> dm_core::Result<std::path::PathBuf> {
    download(
        &default_client().unwrap(),
        opts,
        Arc::default(),
        CancellationToken::new(),
    )
    .await
}

fn file_count(dir: &tempfile::TempDir) -> usize {
    std::fs::read_dir(dir.path()).unwrap().count()
}

#[tokio::test(flavor = "multi_thread")]
async fn segmented_download_is_byte_exact() {
    let data = payload(5 * 1024 * 1024 + 123);
    let server = serve(data.clone(), Config::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let opts = DownloadOptions::new(server.url("data.bin"), dir.path());
    let progress = Arc::new(Progress::default());

    let path = download(
        &default_client().unwrap(),
        &opts,
        progress.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(path.file_name().unwrap(), "data.bin");
    assert!(std::fs::read(&path).unwrap() == *data);
    assert_eq!(progress.downloaded(), data.len() as u64);
    assert_eq!(progress.path().as_deref(), Some(path.as_path()));
    assert_eq!(file_count(&dir), 1, "no leftover files");
}

#[tokio::test(flavor = "multi_thread")]
async fn falls_back_to_one_stream_without_range_support() {
    let data = payload(3 * 1024 * 1024);
    let config = Config {
        ranges: false,
        ..Config::default()
    };
    let server = serve(data.clone(), config).await;
    let dir = tempfile::tempdir().unwrap();

    let path = run(&DownloadOptions::new(server.url("data.bin"), dir.path()))
        .await
        .unwrap();

    assert!(std::fs::read(&path).unwrap() == *data);
    assert_eq!(file_count(&dir), 1, "no leftover files");
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_file_is_not_overwritten() {
    let data = payload(100_000);
    let server = serve(data.clone(), Config::default()).await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("data.bin"), b"keep me").unwrap();

    let path = run(&DownloadOptions::new(server.url("data.bin"), dir.path()))
        .await
        .unwrap();

    assert_eq!(path.file_name().unwrap(), "data (1).bin");
    assert_eq!(
        std::fs::read(dir.path().join("data.bin")).unwrap(),
        b"keep me"
    );
    assert!(std::fs::read(&path).unwrap() == *data);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelled_download_resumes_where_it_stopped() {
    let data = payload(4 * 1024 * 1024);
    let total = data.len() as u64;
    let config = Config {
        delay: Duration::from_millis(3),
        ..Config::default()
    };
    let server = serve(data.clone(), config).await;
    let dir = tempfile::tempdir().unwrap();
    // An existing file forces a numbered name, which the resume must find again.
    std::fs::write(dir.path().join("data.bin"), b"keep me").unwrap();
    let mut opts = DownloadOptions::new(server.url("data.bin"), dir.path());
    opts.connections = 4;
    let client = default_client().unwrap();

    let progress = Arc::new(Progress::default());
    let cancel = CancellationToken::new();
    let first = tokio::spawn({
        let (client, opts, progress, cancel) = (
            client.clone(),
            opts.clone(),
            progress.clone(),
            cancel.clone(),
        );
        async move { download(&client, &opts, progress, cancel).await }
    });
    while progress.downloaded() < total / 4 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    cancel.cancel();
    assert!(matches!(first.await.unwrap(), Err(Error::Cancelled)));
    let saved = progress.downloaded();
    assert!(saved >= total / 4 && saved < total);
    assert!(dir.path().join("data (1).bin.part.json").exists());

    // Let the server notice the dropped connections before counting again.
    tokio::time::sleep(Duration::from_millis(300)).await;
    server.sent.store(0, Ordering::Relaxed);
    let progress = Arc::new(Progress::default());
    let path = download(&client, &opts, progress.clone(), CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(path.file_name().unwrap(), "data (1).bin");
    assert!(std::fs::read(&path).unwrap() == *data);
    assert_eq!(progress.downloaded(), total);
    // Everything already on disk is skipped. The server may send a little
    // more than what is kept: the probe byte, and the tail of segments that
    // were split while their request was in flight.
    let sent = server.sent.load(Ordering::Relaxed);
    assert!(
        sent > total - saved,
        "{sent} sent for {} missing",
        total - saved
    );
    assert!(
        sent < total - saved / 2,
        "{sent} sent for {} missing",
        total - saved
    );
    assert_eq!(file_count(&dir), 2, "no leftover files");
}

#[tokio::test(flavor = "multi_thread")]
async fn slow_segment_is_split_between_free_connections() {
    let data = payload(16 * 1024 * 1024);
    let config = Config {
        delay: Duration::from_millis(2),
        slow_only_from_zero: true,
        ..Config::default()
    };
    let server = serve(data.clone(), config).await;
    let dir = tempfile::tempdir().unwrap();
    let mut opts = DownloadOptions::new(server.url("data.bin"), dir.path());
    opts.connections = 4;
    let progress = Arc::new(Progress::default());

    let path = download(
        &default_client().unwrap(),
        &opts,
        progress.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert!(std::fs::read(&path).unwrap() == *data);
    assert_eq!(
        progress.downloaded(),
        data.len() as u64,
        "no byte counted twice"
    );
    // One probe and four segments without splitting.
    let requests = server.requests.load(Ordering::Relaxed);
    assert!(requests > 5, "only {requests} requests: nothing was split");
}

#[tokio::test(flavor = "multi_thread")]
async fn two_downloads_of_one_url_never_share_a_file() {
    let data = payload(3 * 1024 * 1024);
    let config = Config {
        delay: Duration::from_millis(1),
        ..Config::default()
    };
    let server = serve(data.clone(), config).await;
    let dir = tempfile::tempdir().unwrap();
    let opts = DownloadOptions::new(server.url("data.bin"), dir.path());

    let (a, b) = tokio::join!(run(&opts), run(&opts));
    let (a, b) = (a.unwrap(), b.unwrap());

    assert_ne!(a, b);
    assert!(std::fs::read(&a).unwrap() == *data);
    assert!(std::fs::read(&b).unwrap() == *data);
    assert_eq!(file_count(&dir), 2, "no leftover files");
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_headers_are_sent_on_every_request() {
    let data = payload(3 * 1024 * 1024);
    let config = Config {
        required_header: Some("cookie: session=abc"),
        ..Config::default()
    };
    let server = serve(data.clone(), config).await;
    let dir = tempfile::tempdir().unwrap();
    let mut opts = DownloadOptions::new(server.url("data.bin"), dir.path());

    let denied = run(&opts).await;
    assert!(
        matches!(denied, Err(Error::Status(s)) if s.as_u16() == 403),
        "{denied:?}"
    );

    opts.headers = vec![("Cookie".into(), "session=abc".into())];
    let path = run(&opts).await.unwrap();
    assert!(std::fs::read(&path).unwrap() == *data);
}

#[tokio::test(flavor = "multi_thread")]
async fn checksum_is_verified() {
    use sha2::Digest;
    let data = payload(2 * 1024 * 1024);
    let digest: String = sha2::Sha256::digest(&data[..])
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let server = serve(data.clone(), Config::default()).await;
    let dir = tempfile::tempdir().unwrap();

    let mut opts = DownloadOptions::new(server.url("good.bin"), dir.path());
    opts.sha256 = Some(digest.to_uppercase());
    run(&opts).await.unwrap();

    let mut opts = DownloadOptions::new(server.url("bad.bin"), dir.path());
    opts.sha256 = Some("00".repeat(32));
    let result = run(&opts).await;
    assert!(
        matches!(&result, Err(Error::Checksum { actual, .. }) if *actual == digest),
        "{result:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn speed_limit_is_respected() {
    let data = payload(2 * 1024 * 1024);
    let server = serve(data.clone(), Config::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut opts = DownloadOptions::new(server.url("data.bin"), dir.path());
    opts.connections = 1;
    opts.limiter = Some(Arc::new(RateLimiter::new(2 * 1024 * 1024)));

    let started = Instant::now();
    let path = run(&opts).await.unwrap();

    // 2 MiB at 2 MiB/s is one second, less the final network read, which
    // nothing has to wait after. Unlimited, this takes a few milliseconds.
    let elapsed = started.elapsed();
    assert!(elapsed >= Duration::from_millis(500), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
    assert!(std::fs::read(&path).unwrap() == *data);
}

#[tokio::test(flavor = "multi_thread")]
async fn busy_server_is_retried() {
    let data = payload(100_000);
    let config = Config {
        busy_for: 2,
        ..Config::default()
    };
    let server = serve(data.clone(), config).await;
    let dir = tempfile::tempdir().unwrap();

    let path = run(&DownloadOptions::new(server.url("data.bin"), dir.path()))
        .await
        .unwrap();

    assert!(std::fs::read(&path).unwrap() == *data);
}
