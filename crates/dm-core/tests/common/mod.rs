//! A minimal local HTTP server for the end-to-end tests.
#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const CHUNK: usize = 16 * 1024;

#[derive(Clone)]
pub struct Config {
    pub ranges: bool,
    /// Pause after each 16 KiB sent.
    pub delay: Duration,
    /// Apply `delay` only to responses that start at offset 0.
    pub slow_only_from_zero: bool,
    /// A lower-case `name: value` request line without which the answer is 403.
    pub required_header: Option<&'static str>,
    /// Answer this many requests with 429 before behaving.
    pub busy_for: u64,
    /// Bodies served at specific lower-case paths instead of the payload.
    pub routes: HashMap<String, Vec<u8>>,
    /// Header lines added to every answer, each ending in CRLF.
    pub extra_headers: String,
    /// Once this many body bytes have been sent, cut every connection and
    /// answer 404.
    pub dies_after: Option<u64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            ranges: true,
            delay: Duration::ZERO,
            slow_only_from_zero: false,
            required_header: None,
            busy_for: 0,
            routes: HashMap::new(),
            extra_headers: String::new(),
            dies_after: None,
        }
    }
}

pub struct Server {
    base: String,
    /// Body bytes actually sent, across all connections.
    pub sent: Arc<AtomicU64>,
    pub requests: Arc<AtomicU64>,
    /// The requests received, in lower case.
    pub log: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// Every path serves the same payload.
    pub fn url(&self, name: &str) -> String {
        format!("{}/files/{name}", self.base)
    }
}

/// Non-repeating bytes, so a segment written at the wrong offset is detected.
pub fn payload(len: usize) -> Arc<Vec<u8>> {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    Arc::new(
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect(),
    )
}

pub async fn serve(data: Arc<Vec<u8>>, config: Config) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let sent = Arc::new(AtomicU64::new(0));
    let requests = Arc::new(AtomicU64::new(0));
    let log = Arc::new(Mutex::new(Vec::new()));
    tokio::spawn({
        let (sent, requests, log) = (sent.clone(), requests.clone(), log.clone());
        async move {
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                if requests.fetch_add(1, Ordering::Relaxed) < config.busy_for {
                    tokio::spawn(refuse(stream));
                    continue;
                }
                tokio::spawn(handle(
                    stream,
                    data.clone(),
                    config.clone(),
                    sent.clone(),
                    log.clone(),
                ));
            }
        }
    });
    Server {
        base,
        sent,
        requests,
        log,
    }
}

async fn refuse(mut stream: TcpStream) {
    let mut buf = [0u8; 1024];
    let _ = stream.read(&mut buf).await;
    let _ = stream
        .write_all(
            b"HTTP/1.1 429 Too Many Requests
Content-Length: 0
Connection: close

",
        )
        .await;
}

async fn handle(
    mut stream: TcpStream,
    data: Arc<Vec<u8>>,
    config: Config,
    sent: Arc<AtomicU64>,
    log: Arc<Mutex<Vec<String>>>,
) {
    let mut request = Vec::new();
    let mut buf = [0u8; 1024];
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        match stream.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => request.extend_from_slice(&buf[..n]),
        }
    }
    let request = String::from_utf8_lossy(&request).to_ascii_lowercase();
    log.lock().unwrap().push(request.clone());
    let dead = || {
        let limit = config.dies_after;
        limit.is_some_and(|limit| sent.load(Ordering::Relaxed) >= limit)
    };
    if dead() {
        let _ = stream
            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        return;
    }
    if let Some(required) = config.required_header
        && !request.lines().any(|line| line.trim() == required)
    {
        let _ = stream
            .write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await;
        return;
    }
    let range = request
        .lines()
        .find_map(|l| l.strip_prefix("range: bytes="))
        .filter(|_| config.ranges)
        .and_then(|r| {
            let (a, b) = r.trim().split_once('-')?;
            Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?))
        });
    let path = request
        .split_whitespace()
        .nth(1)
        .and_then(|target| target.split('?').next())
        .unwrap_or_default();
    let data: &[u8] = match config.routes.get(path) {
        Some(body) => body,
        None => &data,
    };
    let content_type = if data.starts_with(b"#EXTM3U") {
        "application/vnd.apple.mpegurl"
    } else if data.starts_with(b"<!DOCTYPE html>") {
        "text/html; charset=utf-8"
    } else {
        "application/octet-stream"
    };
    let (head, body, offset) = match range {
        Some((a, b)) => (
            format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{b}/{}\r\n",
                data.len()
            ),
            &data[a..=b],
            a,
        ),
        None => ("HTTP/1.1 200 OK\r\n".to_owned(), data, 0),
    };
    let head = format!(
        "{head}Content-Type: {content_type}\r\nContent-Length: {}\r\nETag: \"v1\"\r\n{}Connection: close\r\n\r\n",
        body.len(),
        config.extra_headers
    );
    if stream.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    let slow = !config.delay.is_zero() && (offset == 0 || !config.slow_only_from_zero);
    for chunk in body.chunks(CHUNK) {
        if dead() || stream.write_all(chunk).await.is_err() {
            return;
        }
        sent.fetch_add(chunk.len() as u64, Ordering::Relaxed);
        if slow {
            tokio::time::sleep(config.delay).await;
        }
    }
    let _ = stream.shutdown().await;
}
