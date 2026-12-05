//! The site grabber against a small site.

mod common;

use std::collections::HashMap;

use common::{Config, payload, serve};
use dm_core::{CancellationToken, Error, GrabOptions, GrabProgress, default_client, grab};

fn page(body: &str) -> Vec<u8> {
    format!("<!DOCTYPE html><html><body>{body}</body></html>").into_bytes()
}

async fn site() -> common::Server {
    let mut routes = HashMap::new();
    routes.insert(
        "/files/index.html".to_owned(),
        page(
            r##"<a href="a.pdf">A</a> <img src="img/logo.png"> <a href="#top">top</a>
               <a href="sub/page2.html">next</a> <a href="mailto:x@y.z">mail</a>
               <a href="http://elsewhere.invalid/x.zip">other site file</a>
               <a href="http://elsewhere.invalid/page.html">other site page</a>
               <a href="private/secret.html">closed</a> <a href="download">no extension</a>"##,
        ),
    );
    routes.insert(
        "/files/sub/page2.html".to_owned(),
        page(r#"<a href="../index.html">back</a> <a href="b.zip">B</a> <a href="deep/page3.html">3</a> <a href="../a.pdf">A again</a>"#),
    );
    routes.insert(
        "/files/sub/deep/page3.html".to_owned(),
        page(r#"<a href="c.pdf">C</a>"#),
    );
    routes.insert(
        "/files/private/secret.html".to_owned(),
        page(r#"<a href="d.pdf">D</a>"#),
    );
    routes.insert(
        "/robots.txt".to_owned(),
        b"User-agent: *\nDisallow: /files/private/\n".to_vec(),
    );
    serve(
        payload(100),
        Config {
            routes,
            ..Config::default()
        },
    )
    .await
}

async fn names(server: &common::Server, depth: u32, filter: &str) -> Vec<String> {
    let mut opts = GrabOptions::new(server.url("index.html"));
    opts.depth = depth;
    opts.extensions = GrabOptions::parse_extensions(filter);
    let found = grab(
        &default_client().unwrap(),
        &opts,
        &GrabProgress::default(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    found.into_iter().map(|file| file.name).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn follows_the_site_to_the_chosen_depth() {
    let server = site().await;
    assert_eq!(names(&server, 0, "").await, ["a.pdf", "x.zip", "logo.png"]);
    // "download" has no extension: it is only known to be a file once asked.
    assert_eq!(
        names(&server, 1, "").await,
        ["a.pdf", "x.zip", "logo.png", "b.zip", "download"]
    );
    assert_eq!(
        names(&server, 5, "").await,
        ["a.pdf", "x.zip", "logo.png", "b.zip", "download", "c.pdf"]
    );
    assert_eq!(names(&server, 5, "pdf").await, ["a.pdf", "c.pdf"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_progress_and_refuses_what_is_not_a_page() {
    let server = site().await;
    let client = default_client().unwrap();
    let progress = GrabProgress::default();
    let mut opts = GrabOptions::new(server.url("index.html"));
    opts.depth = 5;
    let found = grab(&client, &opts, &progress, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!((progress.pages(), progress.files()), (3, found.len()));
    assert!(found[0].url.ends_with("/files/a.pdf"));

    opts.max_pages = 1;
    let limited = grab(
        &client,
        &opts,
        &GrabProgress::default(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(limited.len(), 3);

    for bad in [
        server.url("a.pdf"),
        "ftp://x.org/".to_owned(),
        "nonsense".to_owned(),
    ] {
        let result = grab(
            &client,
            &GrabOptions::new(bad),
            &GrabProgress::default(),
            &CancellationToken::new(),
        )
        .await;
        assert!(matches!(result, Err(Error::Grab(_))), "{result:?}");
    }
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let result = grab(&client, &opts, &GrabProgress::default(), &cancelled).await;
    assert!(matches!(result, Err(Error::Cancelled)));
}
