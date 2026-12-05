//! Looking for a newer version, against a local stand-in for GitHub.

mod common;

use std::collections::HashMap;

use common::{Config, payload, serve};
use dm_core::{check_update, default_client};

#[tokio::test]
async fn finds_a_newer_release_and_nothing_else() {
    let mut routes = HashMap::new();
    let base = "SuperTelechargeur-9.0.0";
    let release = format!(
        r#"{{
            "tag_name": "v9.0.0",
            "html_url": "http://example.org/releases/v9.0.0",
            "assets": [
                {{"name": "{base}-linux-x64.tar.gz", "browser_download_url": "http://example.org/l"}},
                {{"name": "{base}-windows-x64-setup.exe",
                  "browser_download_url": "http://example.org/setup.exe",
                  "digest": "sha256:00ff"}}
            ]
        }}"#
    );
    routes.insert("/files/latest".to_owned(), release.into_bytes());
    routes.insert("/files/garbage".to_owned(), b"<html>".to_vec());
    let server = serve(
        payload(10),
        Config {
            routes,
            ..Config::default()
        },
    )
    .await;
    let client = default_client().unwrap();

    let update = check_update(&client, &server.url("latest"), "0.1.0")
        .await
        .unwrap()
        .expect("9.0.0 is newer than 0.1.0");
    assert_eq!(update.version, "9.0.0");
    assert_eq!(update.page, "http://example.org/releases/v9.0.0");
    if cfg!(all(windows, target_arch = "x86_64")) {
        let installer = update.installer.unwrap();
        assert_eq!(installer.url, "http://example.org/setup.exe");
        assert_eq!(installer.file_name, format!("{base}-windows-x64-setup.exe"));
        assert_eq!(installer.sha256.as_deref(), Some("00ff"));
    }

    let same = check_update(&client, &server.url("latest"), "9.0.0").await;
    assert_eq!(same.unwrap(), None);
    let garbage = check_update(&client, &server.url("garbage"), "0.1.0").await;
    assert!(
        garbage
            .unwrap_err()
            .to_string()
            .starts_with("cannot check for updates")
    );
}
