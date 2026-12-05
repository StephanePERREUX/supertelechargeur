//! FTP downloads against a small fake server.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;

use dm_core::{CancellationToken, DownloadOptions, Error, Progress, default_client, download};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

#[derive(Default)]
struct Seen {
    logins: AtomicUsize,
    /// Largest offset a client asked to resume from.
    resumed_from: AtomicU64,
    /// When not zero, the first transfer is cut after this many bytes.
    cut_after: AtomicU64,
    /// Pause between 16 KiB blocks, in milliseconds.
    delay: AtomicU64,
}

/// Serves `data` as `pub/file.bin` to the user "jo" with password "secret".
async fn serve(data: Vec<u8>, seen: Arc<Seen>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let data = Arc::new(data);
    tokio::spawn(async move {
        while let Ok((control, _)) = listener.accept().await {
            tokio::spawn(session(control, data.clone(), seen.clone()));
        }
    });
    port
}

async fn session(control: TcpStream, data: Arc<Vec<u8>>, seen: Arc<Seen>) -> std::io::Result<()> {
    let (reader, mut writer) = control.into_split();
    let mut lines = BufReader::new(reader).lines();
    writer.write_all(b"220 ready\r\n").await?;
    let (mut user, mut passive, mut offset) = (String::new(), None, 0usize);
    while let Some(line) = lines.next_line().await? {
        let (command, argument) = line.split_once(' ').unwrap_or((&line, ""));
        let reply = match command.to_ascii_uppercase().as_str() {
            "USER" => {
                user = argument.to_owned();
                "331 password?".to_owned()
            }
            "PASS" if user == "jo" && argument == "secret" => {
                seen.logins.fetch_add(1, Ordering::Relaxed);
                "230 welcome".to_owned()
            }
            "PASS" => "530 wrong login".to_owned(),
            "TYPE" => "200 ok".to_owned(),
            "SIZE" if argument == "pub/file.bin" => format!("213 {}", data.len()),
            "SIZE" => "550 no such file".to_owned(),
            "PASV" | "EPSV" => {
                let listener = TcpListener::bind("127.0.0.1:0").await?;
                let port = listener.local_addr()?.port();
                passive = Some(listener);
                if command.eq_ignore_ascii_case("PASV") {
                    format!(
                        "227 Entering Passive Mode (127,0,0,1,{},{})",
                        port >> 8,
                        port & 255
                    )
                } else {
                    format!("229 Entering Extended Passive Mode (|||{port}|)")
                }
            }
            "REST" => {
                offset = argument.parse().unwrap();
                seen.resumed_from
                    .fetch_max(offset as u64, Ordering::Relaxed);
                "350 ok".to_owned()
            }
            "RETR" if argument == "pub/file.bin" => {
                let (mut socket, _) = passive.take().unwrap().accept().await?;
                writer.write_all(b"150 here it comes\r\n").await?;
                let cut = seen.cut_after.swap(0, Ordering::Relaxed) as usize;
                let end = if cut > 0 { offset + cut } else { data.len() };
                for block in data[offset..end].chunks(16 * 1024) {
                    if socket.write_all(block).await.is_err() {
                        return Ok(());
                    }
                    let delay = seen.delay.load(Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
                if cut > 0 {
                    // A dead connection: both channels go away.
                    return Ok(());
                }
                offset = 0;
                drop(socket);
                "226 done".to_owned()
            }
            "RETR" => "550 no such file".to_owned(),
            "QUIT" => "221 bye".to_owned(),
            _ => "502 not implemented".to_owned(),
        };
        writer.write_all(format!("{reply}\r\n").as_bytes()).await?;
    }
    Ok(())
}

fn payload(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| (i as u32).wrapping_mul(2_654_435_761).to_le_bytes()[1])
        .collect()
}

fn leftovers(dir: &tempfile::TempDir) -> Vec<String> {
    std::fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn ftp_file_survives_a_cut_connection() {
    let data = payload(700_000);
    let seen = Arc::new(Seen::default());
    seen.cut_after.store(200_000, Ordering::Relaxed);
    let port = serve(data.clone(), seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let opts = DownloadOptions::new(
        format!("ftp://jo:secret@127.0.0.1:{port}/pub/file.bin"),
        dir.path(),
    );
    let progress = Arc::new(Progress::default());

    let path = download(
        &default_client().unwrap(),
        &opts,
        progress.clone(),
        CancellationToken::new(),
    )
    .await
    .unwrap();

    assert_eq!(path.file_name().unwrap(), "file.bin");
    assert!(std::fs::read(&path).unwrap() == data);
    assert_eq!(seen.resumed_from.load(Ordering::Relaxed), 200_000);
    assert_eq!(seen.logins.load(Ordering::Relaxed), 2);
    assert_eq!(
        (progress.downloaded(), progress.total()),
        (700_000, Some(700_000))
    );
    assert_eq!(leftovers(&dir), ["file.bin"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn interrupted_ftp_download_resumes() {
    let data = payload(1_000_000);
    let seen = Arc::new(Seen::default());
    seen.delay.store(10, Ordering::Relaxed);
    let port = serve(data.clone(), seen.clone()).await;
    let dir = tempfile::tempdir().unwrap();
    let mut opts = DownloadOptions::new(
        format!("ftp://jo:secret@127.0.0.1:{port}/pub/file.bin"),
        dir.path(),
    );
    opts.file_name = Some("copy.bin".into());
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
    while progress.downloaded() < 200_000 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    cancel.cancel();
    assert!(matches!(first.await.unwrap(), Err(Error::Cancelled)));
    assert!(dir.path().join("copy.bin.part").exists());

    seen.delay.store(0, Ordering::Relaxed);
    let path = download(&client, &opts, Arc::default(), CancellationToken::new())
        .await
        .unwrap();

    assert_eq!(path.file_name().unwrap(), "copy.bin");
    assert!(std::fs::read(&path).unwrap() == data);
    assert!(seen.resumed_from.load(Ordering::Relaxed) >= 200_000);
    assert_eq!(leftovers(&dir), ["copy.bin"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn ftp_refusals_are_reported_and_leave_nothing() {
    let seen = Arc::new(Seen::default());
    let port = serve(payload(10), seen).await;
    let dir = tempfile::tempdir().unwrap();
    let client = default_client().unwrap();
    for address in [
        format!("ftp://jo:secret@127.0.0.1:{port}/pub/missing.bin"),
        format!("ftp://jo:wrong@127.0.0.1:{port}/pub/file.bin"),
        format!("ftp://127.0.0.1:{port}/pub/file.bin"),
    ] {
        let opts = DownloadOptions::new(address, dir.path());
        let result = download(&client, &opts, Arc::default(), CancellationToken::new()).await;
        assert!(matches!(result, Err(Error::Ftp(_))), "{result:?}");
    }
    assert!(leftovers(&dir).is_empty());
}
