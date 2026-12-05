//! BitTorrent downloads from a seeder running in this process. Peers are
//! given by address, so nothing here touches the network outside the machine.

mod common;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::{Config, payload, serve};
use dm_core::{CancellationToken, DownloadOptions, Progress, default_client, download};
use librqbit::{
    CreateTorrentOptions, CreateTorrentResult, ListenerOptions, Session, SessionOptions,
};

/// Shares `path` (a file or a folder) and says where peers can reach it.
async fn seed(path: &Path) -> (Arc<Session>, CreateTorrentResult, SocketAddr) {
    let options = SessionOptions {
        dht: None,
        disable_trackers: true,
        disable_local_service_discovery: true,
        persistence: None,
        listen: Some(ListenerOptions {
            listen_addr: "127.0.0.1:0".parse().unwrap(),
            ..ListenerOptions::default()
        }),
        ..SessionOptions::default()
    };
    let session = Session::new_with_opts(path.parent().unwrap().to_owned(), options)
        .await
        .unwrap();
    let (torrent, _handle) = session
        .create_and_serve_torrent(
            path,
            CreateTorrentOptions {
                // Small pieces, so that small files span several of them.
                piece_length: Some(32 * 1024),
                ..CreateTorrentOptions::default()
            },
        )
        .await
        .unwrap();
    let port = session.listen_addr().unwrap().port();
    (session, torrent, SocketAddr::from(([127, 0, 0, 1], port)))
}

fn options(url: String, dir: &Path, peer: SocketAddr) -> DownloadOptions {
    let mut opts = DownloadOptions::new(url, dir);
    opts.peers = vec![peer];
    opts.torrent_discovery = false;
    opts
}

#[tokio::test(flavor = "multi_thread")]
async fn torrent_file_of_several_files_fills_a_folder() {
    let source = tempfile::tempdir().unwrap();
    let album = source.path().join("album");
    std::fs::create_dir_all(album.join("extras")).unwrap();
    let (first, second) = (payload(700_000), payload(90_001));
    std::fs::write(album.join("one.bin"), &*first).unwrap();
    std::fs::write(album.join("extras").join("two.bin"), &*second).unwrap();
    let (seeder, torrent, peer) = seed(&album).await;

    let mut routes = HashMap::new();
    routes.insert(
        "/files/album.torrent".to_owned(),
        torrent.as_bytes().unwrap().to_vec(),
    );
    let server = serve(
        payload(10),
        Config {
            routes,
            ..Config::default()
        },
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let opts = options(server.url("album.torrent"), dir.path(), peer);
    let progress = Arc::new(Progress::default());

    let client = default_client().unwrap();
    let fetching = download(&client, &opts, progress.clone(), CancellationToken::new());
    let path = tokio::time::timeout(Duration::from_secs(60), fetching)
        .await
        .expect("the torrent did not finish in time")
        .unwrap();

    assert_eq!(path, dir.path().join("album"));
    assert!(std::fs::read(path.join("one.bin")).unwrap() == *first);
    assert!(std::fs::read(path.join("extras").join("two.bin")).unwrap() == *second);
    assert_eq!(
        (progress.downloaded(), progress.total()),
        (790_001, Some(790_001))
    );
    seeder.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn magnet_link_of_one_file_saves_that_file_and_resumes() {
    let source = tempfile::tempdir().unwrap();
    let data = payload(1_200_000);
    std::fs::write(source.path().join("song.bin"), &*data).unwrap();
    let (seeder, torrent, peer) = seed(&source.path().join("song.bin")).await;
    let dir = tempfile::tempdir().unwrap();
    let opts = options(torrent.as_magnet().to_string(), dir.path(), peer);
    let client = default_client().unwrap();

    // Half of the file is already there, as after an interruption.
    std::fs::write(dir.path().join("song.bin"), &data[..600_000]).unwrap();

    let fetching = download(&client, &opts, Arc::default(), CancellationToken::new());
    let path = tokio::time::timeout(Duration::from_secs(60), fetching)
        .await
        .expect("the torrent did not finish in time")
        .unwrap();

    assert_eq!(path, dir.path().join("song.bin"));
    assert!(std::fs::read(&path).unwrap() == *data);
    seeder.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn torrent_contents_can_be_listed_and_chosen() {
    let source = tempfile::tempdir().unwrap();
    let album = source.path().join("album");
    std::fs::create_dir_all(album.join("extras")).unwrap();
    let (first, second) = (payload(900_000), payload(400_000));
    std::fs::write(album.join("one.bin"), &*first).unwrap();
    std::fs::write(album.join("extras").join("two.bin"), &*second).unwrap();
    let (seeder, torrent, peer) = seed(&album).await;
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(torrent.as_magnet().to_string(), dir.path(), peer);
    let client = default_client().unwrap();

    let cancel = CancellationToken::new();
    let listing = dm_core::torrent_contents(&client, &opts, &cancel);
    let mut files = tokio::time::timeout(Duration::from_secs(60), listing)
        .await
        .expect("the listing did not arrive in time")
        .unwrap();
    assert_eq!(
        std::fs::read_dir(dir.path()).unwrap().count(),
        0,
        "listing writes nothing"
    );
    let wanted = files
        .iter()
        .position(|file| file.name == "extras/two.bin")
        .unwrap();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    let seen: Vec<(&str, u64)> = files
        .iter()
        .map(|file| (file.name.as_str(), file.size))
        .collect();
    assert_eq!(seen, [("extras/two.bin", 400_000), ("one.bin", 900_000)]);

    opts.only_files = Some(vec![wanted]);
    // Accepting incoming connections must not get in the way, even on a
    // port somebody else already has.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    opts.torrent_listen = Some(taken.local_addr().unwrap());
    let fetching = download(&client, &opts, Arc::default(), CancellationToken::new());
    let path = tokio::time::timeout(Duration::from_secs(60), fetching)
        .await
        .expect("the torrent did not finish in time")
        .unwrap();

    assert_eq!(path, dir.path().join("album"));
    assert!(std::fs::read(path.join("extras").join("two.bin")).unwrap() == *second);
    // The other file was not asked for: at most the piece it shares.
    let other = std::fs::read(path.join("one.bin")).unwrap_or_default();
    assert!(other != *first, "the whole torrent was downloaded");
    seeder.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn finished_torrent_is_shared_until_told_to_stop() {
    let source = tempfile::tempdir().unwrap();
    let data = payload(1_000_000);
    std::fs::write(source.path().join("song.bin"), &*data).unwrap();
    let (seeder, torrent, peer) = seed(&source.path().join("song.bin")).await;
    let dir = tempfile::tempdir().unwrap();
    let mut opts = options(torrent.as_magnet().to_string(), dir.path(), peer);
    // A port nobody uses, so that the next peer knows where to knock.
    let port = {
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port()
    };
    let here = SocketAddr::from(([127, 0, 0, 1], port));
    opts.torrent_listen = Some(here);
    let stop = CancellationToken::new();
    opts.seed = Some(dm_core::Seed {
        ratio_percent: 0,
        stop: stop.clone(),
    });
    let client = default_client().unwrap();
    let progress = Arc::new(Progress::default());

    let fetching = download(&client, &opts, progress.clone(), CancellationToken::new());
    tokio::time::timeout(Duration::from_secs(60), fetching)
        .await
        .expect("the torrent did not finish in time")
        .unwrap();
    assert!(progress.is_seeding());
    // The first seeder leaves: from now on the data can only come from us.
    seeder.stop().await;

    let elsewhere = tempfile::tempdir().unwrap();
    let second = options(torrent.as_magnet().to_string(), elsewhere.path(), here);
    let fetching = download(&client, &second, Arc::default(), CancellationToken::new());
    let copy = tokio::time::timeout(Duration::from_secs(60), fetching)
        .await
        .expect("nothing was shared in time")
        .unwrap();
    assert!(std::fs::read(copy).unwrap() == *data);

    stop.cancel();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while progress.is_seeding() && std::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!progress.is_seeding(), "sharing did not stop");
    assert_eq!(progress.upload_speed(), 0);
}
