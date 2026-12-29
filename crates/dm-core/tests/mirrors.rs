//! End-to-end tests of downloads that use the same file from several places.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::{Config, Server, payload, serve};
use dm_core::{
    CancellationToken, DownloadOptions, Error, Manager, NewDownload, Progress, Settings,
    SourceState, Status, default_client, download, find_copies,
};

const MB: usize = 1024 * 1024;

/// Slow enough for the other sources to join in.
fn slow() -> Config {
    Config {
        delay: Duration::from_millis(15),
        ..Config::default()
    }
}

async fn run(opts: &DownloadOptions, progress: &Arc<Progress>) -> dm_core::Result<PathBuf> {
    let client = default_client().unwrap();
    let running = download(&client, opts, progress.clone(), CancellationToken::new());
    tokio::time::timeout(Duration::from_secs(60), running)
        .await
        .expect("the download hangs")
}

fn state(progress: &Progress, url: &str) -> Option<SourceState> {
    let sources = progress.sources();
    sources.iter().find(|s| s.url == url).map(|s| s.state)
}

fn files(dir: &Path) -> usize {
    std::fs::read_dir(dir).unwrap().count()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mirror_shares_the_work_without_seeing_the_cookies() {
    let data = payload(12 * MB + 5);
    let server = serve(data.clone(), slow()).await;
    let mirror = serve(data.clone(), slow()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut opts = DownloadOptions::new(server.url("data.bin"), dir.path());
    opts.headers = vec![
        ("Cookie".into(), "session=secret".into()),
        ("User-Agent".into(), "tester".into()),
    ];
    opts.mirrors = vec![mirror.url("copy.bin")];
    let progress = Arc::new(Progress::default());

    let path = run(&opts, &progress).await.unwrap();

    assert!(std::fs::read(&path).unwrap() == *data);
    assert_eq!(path.file_name().unwrap(), "data.bin");
    assert_eq!(files(dir.path()), 1, "no leftover files");
    for source in progress.sources() {
        assert_eq!(source.connections, 0);
        assert!(source.downloaded > MB as u64, "{source:?} hardly used");
    }
    let has = |server: &Server, text: &str| {
        let log = server.log.lock().unwrap();
        log.iter().any(|request| request.contains(text))
    };
    assert!(has(&server, "session=secret"));
    assert!(!has(&mirror, "session=secret"), "the cookie leaked");
    assert!(has(&mirror, "user-agent: tester"));
}

#[tokio::test(flavor = "multi_thread")]
async fn another_file_is_not_taken_for_a_mirror() {
    let data = payload(6 * MB);
    let server = serve(data.clone(), slow()).await;
    // Same size but another start, and another size.
    let mut changed = data.to_vec();
    changed[10] ^= 1;
    let other = serve(Arc::new(changed), Config::default()).await;
    let longer = serve(payload(6 * MB + 1), Config::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut opts = DownloadOptions::new(server.url("data.bin"), dir.path());
    opts.mirrors = vec![
        other.url("data.bin"),
        longer.url("data.bin"),
        "http://127.0.0.1:9/data.bin".into(),
    ];
    let progress = Arc::new(Progress::default());

    let path = run(&opts, &progress).await.unwrap();

    assert!(std::fs::read(&path).unwrap() == *data);
    assert_eq!(
        state(&progress, &opts.mirrors[0]),
        Some(SourceState::Different)
    );
    assert_eq!(
        state(&progress, &opts.mirrors[1]),
        Some(SourceState::Different)
    );
    assert_ne!(
        state(&progress, &opts.mirrors[2]),
        Some(SourceState::Usable)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mirror_takes_over_when_the_server_dies() {
    let data = payload(10 * MB);
    let config = Config {
        dies_after: Some(2 * MB as u64),
        ..slow()
    };
    let server = serve(data.clone(), config).await;
    let mirror = serve(data.clone(), slow()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut opts = DownloadOptions::new(server.url("data.bin"), dir.path());
    opts.mirrors = vec![mirror.url("data.bin")];
    let progress = Arc::new(Progress::default());

    let path = run(&opts, &progress).await.unwrap();

    assert!(std::fs::read(&path).unwrap() == *data);
    let given = server.sent.load(Ordering::Relaxed);
    assert!(given >= 2 * MB as u64, "the server never died");
    assert!(given < 4 * MB as u64, "it went on after its death");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_far_slower_source_does_not_hold_the_download_back() {
    let data = payload(8 * MB);
    let crawling = Config {
        delay: Duration::from_millis(400),
        ..Config::default()
    };
    let server = serve(data.clone(), crawling).await;
    let mirror = serve(data.clone(), Config::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut opts = DownloadOptions::new(server.url("data.bin"), dir.path());
    opts.mirrors = vec![mirror.url("data.bin")];
    let started = std::time::Instant::now();

    let path = run(&opts, &Arc::default()).await.unwrap();

    assert!(std::fs::read(&path).unwrap() == *data);
    // Alone, eight connections at 40 KB/s would need 25 seconds.
    assert!(started.elapsed() < Duration::from_secs(15));
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_data_from_an_announced_mirror_is_caught_and_fetched_again() {
    use base64::Engine;
    use sha2::Digest;
    let data = payload(12 * MB);
    let mut altered = data.to_vec();
    // All but the ends, which are compared beforehand, in the places the
    // random extracts seldom hit.
    for at in (MB..11 * MB).step_by(256 * 1024) {
        altered[at] ^= 1;
    }
    let mirror = serve(Arc::new(altered), slow()).await;
    let digest = base64::prelude::BASE64_STANDARD.encode(sha2::Sha256::digest(&data[..]));
    let config = Config {
        extra_headers: format!(
            "Link: <{}>; rel=duplicate; pri=1\r\nRepr-Digest: sha-256=:{digest}:\r\n",
            mirror.url("data.bin")
        ),
        ..slow()
    };
    let server = serve(data.clone(), config).await;
    let dir = tempfile::tempdir().unwrap();
    let opts = DownloadOptions::new(server.url("data.bin"), dir.path());

    let path = run(&opts, &Arc::default()).await.unwrap();

    assert!(mirror.requests.load(Ordering::Relaxed) > 0, "not tried");
    assert!(std::fs::read(&path).unwrap() == *data);
    assert_eq!(path.file_name().unwrap(), "data.bin");
    assert_eq!(files(dir.path()), 1, "no leftover files");

    // The option leaves announced mirrors alone.
    let before = mirror.requests.load(Ordering::Relaxed);
    let mut opts = DownloadOptions::new(server.url("again.bin"), dir.path());
    opts.announced_mirrors = false;
    run(&opts, &Arc::default()).await.unwrap();
    assert_eq!(mirror.requests.load(Ordering::Relaxed), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_metalink_downloads_the_file_it_describes() {
    let data = payload(5 * MB);
    let mirror = serve(data.clone(), Config::default()).await;
    let document = format!(
        r#"<metalink xmlns="urn:ietf:params:xml:ns:metalink"><file name="real.iso">
           <size>{}</size><url priority="1">http://127.0.0.1:9/dead.iso</url>
           <url priority="2">{}</url></file></metalink>"#,
        data.len(),
        mirror.url("x.iso")
    );
    let mut config = Config::default();
    let two = document.replace(
        "</metalink>",
        "<file name=\"b\"/><file name=\"c\"></file></metalink>",
    );
    let path = "/files/list.meta4".to_owned();
    config.routes.insert(path, document.into_bytes());
    config
        .routes
        .insert("/files/two.meta4".into(), two.into_bytes());
    let server = serve(payload(10), config).await;
    let dir = tempfile::tempdir().unwrap();
    let mut opts = DownloadOptions::new(server.url("list.meta4"), dir.path());
    opts.max_retries = 0;

    let path = run(&opts, &Arc::default()).await.unwrap();
    assert_eq!(path.file_name().unwrap(), "real.iso");
    assert!(std::fs::read(&path).unwrap() == *data);

    opts.url = server.url("two.meta4");
    let refused = run(&opts, &Arc::default()).await;
    assert!(matches!(refused, Err(Error::Mirror(_))), "{refused:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn copies_found_on_the_web_are_the_same_file() {
    let data = payload(3 * MB);
    let server = serve(data.clone(), Config::default()).await;
    let direct = serve(data.clone(), Config::default()).await;
    let linked = serve(data.clone(), Config::default()).await;
    let fake = serve(payload(3 * MB + 1), Config::default()).await;
    let page = format!(
        "<!DOCTYPE html><a href='{}'>get</a><a href='{}'>other</a>",
        linked.url("Data.bin"),
        linked.url("else.bin")
    );
    let mut config = Config::default();
    config
        .routes
        .insert("/files/page".into(), page.into_bytes());
    let site = serve(payload(10), config).await;
    let found = format!(
        "<!DOCTYPE html><a href='{}'>1</a><a href='{}'>2</a><a href='{}'>3</a><a href='{}'>4</a>",
        direct.url("data.bin"),
        fake.url("data.bin"),
        site.url("page"),
        server.url("data.bin"),
    );
    let mut config = Config::default();
    config
        .routes
        .insert("/files/search".into(), found.into_bytes());
    let engine = serve(payload(10), config).await;
    let search = format!("{}?q={{query}}", engine.url("search"));

    let opts = DownloadOptions::new(server.url("data.bin"), "unused");
    let client = default_client().unwrap();
    let never = CancellationToken::new();
    let copies = find_copies(&client, &opts, None, &search, &never)
        .await
        .unwrap();

    let mut expected = [direct.url("data.bin"), linked.url("Data.bin")];
    expected.sort();
    assert_eq!(copies, expected);
    let asked = engine.log.lock().unwrap()[0].clone();
    assert!(asked.contains("q=%22data%2ebin%22"), "{asked}");

    let refused = find_copies(&client, &opts, None, "https://x.org/", &never).await;
    assert!(matches!(refused, Err(Error::Mirror(_))));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_whose_server_is_gone_is_finished_from_a_mirror() {
    let data = payload(8 * MB);
    let config = Config {
        dies_after: Some(3 * MB as u64),
        ..slow()
    };
    let server = serve(data.clone(), config).await;
    let mirror = serve(data.clone(), Config::default()).await;
    let wrong = serve(payload(8 * MB + 1), Config::default()).await;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("queue.db");
    let saved = dir.path().join("saved");
    let open = || {
        let handle = tokio::runtime::Handle::current();
        Manager::open(&db, handle, Settings::with_dir(&saved)).unwrap()
    };
    let until = async |manager: &Manager, status: Status| {
        for _ in 0..1500 {
            let item = manager.list().remove(0);
            if item.status == status {
                return item;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("still {:?}", manager.list());
    };
    let manager = open();
    let id = manager
        .add(NewDownload {
            url: server.url("data.bin"),
            ..NewDownload::default()
        })
        .unwrap();
    let failed = until(&manager, Status::Failed).await;
    assert!(failed.downloaded > 0);

    // Copies are compared with what is already on disk.
    let (opts, target) = manager.description(id).unwrap();
    assert_eq!(target.as_deref(), failed.path.as_deref());
    assert_eq!(opts.url, failed.url);

    let mirrors = vec![wrong.url("data.bin"), mirror.url("data.bin")];
    manager.set_mirrors(id, mirrors.clone());
    let done = until(&manager, Status::Completed).await;
    assert_eq!(done.mirrors, mirrors);
    assert_eq!(done.path, failed.path);
    assert!(std::fs::read(done.path.unwrap()).unwrap() == *data);
    assert!(
        mirror.sent.load(Ordering::Relaxed) < data.len() as u64,
        "started over instead of finishing"
    );
    manager.shutdown().await;
    drop(manager);
    assert_eq!(open().list()[0].mirrors, mirrors, "not saved");
}
