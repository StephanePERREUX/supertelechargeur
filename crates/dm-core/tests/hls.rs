//! End-to-end tests of HLS video downloads.

mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::{Config, payload, serve};
use dm_core::{CancellationToken, DownloadOptions, Error, Progress, default_client, download};

/// `count` segments of different sizes cut out of non-repeating bytes.
fn segments(count: usize, size: usize) -> Vec<Vec<u8>> {
    let data = payload(count * (size + count));
    let mut offset = 0;
    (0..count)
        .map(|i| {
            let segment = data[offset..offset + size + i].to_vec();
            offset += size + i;
            segment
        })
        .collect()
}

fn encrypt(key: &[u8; 16], iv: &[u8; 16], plain: &[u8]) -> Vec<u8> {
    use cbc::cipher::{BlockModeEncrypt, KeyIvInit, block_padding::Pkcs7};
    let mut buffer = plain.to_vec();
    buffer.resize(plain.len() + 16, 0);
    let length = cbc::Encryptor::<aes::Aes128>::new(key.into(), iv.into())
        .encrypt_padded::<Pkcs7>(&mut buffer, plain.len())
        .unwrap()
        .len();
    buffer.truncate(length);
    buffer
}

fn leftovers(dir: &tempfile::TempDir) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[tokio::test(flavor = "multi_thread")]
async fn master_playlist_becomes_one_file_in_order() {
    let parts = segments(7, 40_000);
    let mut routes = HashMap::new();
    routes.insert(
        "/files/movie.m3u8".to_owned(),
        b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=500000\nsd/index.m3u8\n\
          #EXT-X-STREAM-INF:BANDWIDTH=3000000\nhd/index.m3u8\n"
            .to_vec(),
    );
    routes.insert(
        "/files/sd/index.m3u8".to_owned(),
        b"#EXTM3U\n#EXTINF:1,\nnope.ts\n#EXT-X-ENDLIST\n".to_vec(),
    );
    let mut playlist = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:4\n");
    for (i, part) in parts.iter().enumerate() {
        playlist += &format!("#EXTINF:4.0,\nseg{i}.ts?token=abc\n");
        routes.insert(format!("/files/hd/seg{i}.ts"), part.clone());
    }
    playlist += "#EXT-X-ENDLIST\n";
    routes.insert("/files/hd/index.m3u8".to_owned(), playlist.into_bytes());
    let server = serve(
        payload(10),
        Config {
            routes,
            ..Config::default()
        },
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let opts = DownloadOptions::new(server.url("movie.m3u8"), dir.path());
    let progress = Arc::new(Progress::default());

    let path = download(
        &default_client().unwrap(),
        &opts,
        progress.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    let expected = parts.concat();
    assert_eq!(path.file_name().unwrap(), "movie.ts");
    assert!(std::fs::read(&path).unwrap() == expected);
    assert_eq!(progress.downloaded(), expected.len() as u64);
    assert_eq!(progress.total(), Some(expected.len() as u64));
    assert_eq!(leftovers(&dir), ["movie.ts"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn encrypted_fragmented_stream_is_decrypted() {
    let key = *b"0123456789abcdef";
    let explicit_iv = [7u8; 16];
    let parts = segments(4, 30_000);
    let mut routes = HashMap::new();
    // No .m3u8 in the address: the content type has to give it away.
    routes.insert(
        "/files/play".to_owned(),
        b"#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:3\n#EXT-X-MAP:URI=\"init.mp4\"\n\
          #EXT-X-KEY:METHOD=AES-128,URI=\"key\",IV=0x07070707070707070707070707070707\n\
          #EXTINF:4,\na.m4s\n\
          #EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n\
          #EXTINF:4,\nb.m4s\n#EXTINF:4,\nc.m4s\n#EXT-X-ENDLIST\n"
            .to_vec(),
    );
    routes.insert("/files/key".to_owned(), key.to_vec());
    routes.insert("/files/init.mp4".to_owned(), parts[0].clone());
    routes.insert(
        "/files/a.m4s".to_owned(),
        encrypt(&key, &explicit_iv, &parts[1]),
    );
    // Sequence numbers 4 and 5 are the IVs of the second and third segments.
    routes.insert(
        "/files/b.m4s".to_owned(),
        encrypt(&key, &4u128.to_be_bytes(), &parts[2]),
    );
    routes.insert(
        "/files/c.m4s".to_owned(),
        encrypt(&key, &5u128.to_be_bytes(), &parts[3]),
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
    let mut opts = DownloadOptions::new(server.url("play"), dir.path());
    opts.file_name = Some("My film".into());

    let path = download(
        &default_client().unwrap(),
        &opts,
        Arc::default(),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(path.file_name().unwrap(), "My film.mp4");
    assert!(std::fs::read(&path).unwrap() == parts.concat());
    assert_eq!(leftovers(&dir), ["My film.mp4"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_stream_resumes_with_the_missing_segments_only() {
    let parts = segments(12, 64 * 1024);
    let mut routes = HashMap::new();
    let mut playlist = String::from("#EXTM3U\n");
    for (i, part) in parts.iter().enumerate() {
        playlist += &format!("#EXTINF:4,\nseg{i:02}.ts\n");
        routes.insert(format!("/files/seg{i:02}.ts"), part.clone());
    }
    playlist += "#EXT-X-ENDLIST\n";
    routes.insert("/files/show.m3u8".to_owned(), playlist.into_bytes());
    let config = Config {
        routes,
        delay: Duration::from_millis(5),
        ..Config::default()
    };
    let server = serve(payload(10), config).await;
    let dir = tempfile::tempdir().unwrap();
    let mut opts = DownloadOptions::new(server.url("show.m3u8"), dir.path());
    opts.connections = 2;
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
    while progress.downloaded() < 4 * 64 * 1024 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    cancel.cancel();
    assert!(matches!(first.await.unwrap(), Err(Error::Cancelled)));
    assert!(dir.path().join("show.ts.parts").is_dir());

    tokio::time::sleep(Duration::from_millis(300)).await;
    server.requests.store(0, Ordering::Relaxed);
    let path = download(&client, &opts, Arc::default(), CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(path.file_name().unwrap(), "show.ts");
    assert!(std::fs::read(&path).unwrap() == parts.concat());
    // The probe, the playlist, and at most the eight segments still missing.
    let requests = server.requests.load(Ordering::Relaxed);
    assert!(
        requests <= 2 + 8,
        "{requests} requests: finished segments were fetched again"
    );
    assert_eq!(leftovers(&dir), ["show.ts"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn live_stream_is_refused_without_leaving_files() {
    let mut routes = HashMap::new();
    routes.insert(
        "/files/live.m3u8".to_owned(),
        b"#EXTM3U\n#EXTINF:4,\nnow.ts\n".to_vec(),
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
    let opts = DownloadOptions::new(server.url("live.m3u8"), dir.path());

    let result = download(
        &default_client().unwrap(),
        &opts,
        Arc::default(),
        CancellationToken::new(),
    )
    .await;

    assert!(
        matches!(&result, Err(Error::Stream(reason)) if reason.contains("live")),
        "{result:?}"
    );
    assert!(leftovers(&dir).is_empty());
}
