//! Videos that need ffmpeg, on a machine that does not have it. This file is
//! its own test program because it points the whole process at a missing
//! ffmpeg.

mod common;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use common::{Config, payload, serve};
use dm_core::{CancellationToken, DownloadOptions, Error, default_client, download};

#[tokio::test(flavor = "multi_thread")]
async fn videos_needing_ffmpeg_say_so_before_downloading_anything() {
    // SAFETY: the only test of this program, so nothing else reads the
    // environment while it changes.
    unsafe { std::env::set_var("SUPERTELECHARGEUR_FFMPEG", "no-such-ffmpeg-anywhere") };
    assert!(dm_core::Tool::Ffmpeg.find().is_none());

    let mut routes = HashMap::new();
    routes.insert(
        "/files/film.m3u8".to_owned(),
        b"#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"en\",URI=\"sound.m3u8\"\n\
          #EXT-X-STREAM-INF:BANDWIDTH=800000,AUDIO=\"a\"\npicture.m3u8\n"
            .to_vec(),
    );
    for track in ["picture", "sound"] {
        let playlist = format!("#EXTM3U\n#EXTINF:4,\n{track}0.ts\n#EXT-X-ENDLIST\n");
        routes.insert(format!("/files/{track}.m3u8"), playlist.into_bytes());
    }
    routes.insert(
        "/files/film.mpd".to_owned(),
        b"<?xml version=\"1.0\"?><MPD type=\"static\"></MPD>".to_vec(),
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
    let client = default_client().unwrap();

    for name in ["film.m3u8", "film.mpd"] {
        server.requests.store(0, Ordering::Relaxed);
        let opts = DownloadOptions::new(server.url(name), dir.path());
        let result = download(&client, &opts, Arc::default(), CancellationToken::new()).await;
        let message = result.as_ref().unwrap_err().to_string();
        assert!(
            matches!(result, Err(Error::FfmpegMissing)),
            "{name}: {result:?}"
        );
        assert_eq!(
            dm_core::Tool::missing_in(&message),
            Some(dm_core::Tool::Ffmpeg)
        );
        // The probe and the playlists at most: no segment was fetched.
        assert!(server.requests.load(Ordering::Relaxed) <= 4, "{name}");
    }
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}
