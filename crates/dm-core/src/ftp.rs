//! FTP downloads (`ftp://user:password@host/path`): one connection, resumed
//! with `REST` after an interruption or a network failure. `ftps://` and
//! `ftpes://` encrypt the connection: TLS from the first byte on port 990,
//! requested with `AUTH TLS` on any other port.

use std::io::SeekFrom;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use percent_encoding::percent_decode_str;
use reqwest::Url;
use suppaftp::tokio::{AsyncRustlsConnector, AsyncRustlsFtpStream as AsyncFtpStream};
use suppaftp::types::FileType;
use suppaftp::{FtpError, Status};
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

use crate::engine::{self, DownloadOptions, Error, Progress, Result, State};
use crate::filename;

const MAX_FAILURES: u32 = 5;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const STALL_TIMEOUT: Duration = Duration::from_secs(60);

pub(crate) fn is_ftp(url: &str) -> bool {
    url.split_once("://").is_some_and(|(scheme, _)| {
        ["ftp", "ftps", "ftpes"]
            .iter()
            .any(|known| scheme.eq_ignore_ascii_case(known))
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Security {
    None,
    /// The connection starts in clear and is upgraded with `AUTH TLS`.
    Explicit,
    /// TLS from the first byte, the old way, on a port of its own.
    Implicit,
}

#[derive(Debug, PartialEq)]
struct Location {
    host: String,
    port: u16,
    security: Security,
    user: String,
    password: String,
    /// Path of the file on the server, relative to the login directory.
    path: String,
}

fn locate(url: &str) -> Result<Location> {
    let bad = |reason: &str| Error::Ftp(format!("{reason}: {url}"));
    let parsed = Url::parse(url).map_err(|_| bad("not a valid address"))?;
    let decode = |text: &str| percent_decode_str(text).decode_utf8_lossy().into_owned();
    let path = decode(parsed.path().trim_start_matches('/'));
    if path.is_empty() || path.ends_with('/') {
        return Err(bad("the address names a folder, not a file"));
    }
    let (user, password) = match parsed.username() {
        "" => ("anonymous".to_owned(), "anonymous@".to_owned()),
        user => (decode(user), decode(parsed.password().unwrap_or_default())),
    };
    Ok(Location {
        host: parsed
            .host_str()
            .ok_or_else(|| bad("no server name"))?
            .to_owned(),
        port: parsed.port().unwrap_or(21),
        security: match (parsed.scheme(), parsed.port()) {
            ("ftp", _) => Security::None,
            ("ftps", Some(990)) => Security::Implicit,
            _ => Security::Explicit,
        },
        user,
        password,
        path,
    })
}

/// What went wrong, and whether trying again can help.
enum Failure {
    Retry(String),
    Fatal(Error),
}

impl From<FtpError> for Failure {
    fn from(error: FtpError) -> Self {
        match error {
            FtpError::ConnectionError(error) => Failure::Retry(error.to_string()),
            // The server said no: wrong password, no such file...
            other => Failure::Fatal(Error::Ftp(other.to_string())),
        }
    }
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        Failure::Fatal(error.into())
    }
}

/// Certificates are checked the way the system checks them for browsers.
fn tls() -> std::result::Result<AsyncRustlsConnector, FtpError> {
    use rustls_platform_verifier::ConfigVerifierExt;
    let config = rustls::ClientConfig::with_platform_verifier()
        .map_err(|error| FtpError::SecureError(error.to_string()))?;
    Ok(suppaftp::tokio_rustls::TlsConnector::from(Arc::new(config)).into())
}

async fn connect(location: &Location) -> std::result::Result<AsyncFtpStream, Failure> {
    let address = (location.host.as_str(), location.port);
    let host = location.host.as_str();
    let opening = async {
        match location.security {
            Security::None => AsyncFtpStream::connect(address).await,
            Security::Explicit => {
                let plain = AsyncFtpStream::connect(address).await?;
                plain.into_secure(tls()?, host).await
            }
            Security::Implicit => {
                let mut ftp =
                    AsyncFtpStream::connect_secure_implicit(address, tls()?, host).await?;
                // The library only asks for encrypted data on the explicit
                // path; without this the file itself would travel in clear.
                ftp.custom_command("PBSZ 0", &[Status::CommandOk]).await?;
                ftp.custom_command("PROT P", &[Status::CommandOk]).await?;
                Ok(ftp)
            }
        }
    };
    let mut ftp = timeout(CONNECT_TIMEOUT, opening)
        .await
        .map_err(|_| Failure::Retry("the server does not answer".into()))??;
    // Servers behind a router often announce an address that cannot be reached.
    ftp.set_passive_nat_workaround(true);
    ftp.login(location.user.as_str(), location.password.as_str())
        .await?;
    ftp.transfer_type(FileType::Binary).await?;
    Ok(ftp)
}

pub(crate) async fn download(
    opts: &DownloadOptions,
    progress: &Arc<Progress>,
    cancel: &CancellationToken,
) -> Result<PathBuf> {
    let location = locate(&opts.url)?;
    let name = match &opts.file_name {
        Some(name) => name.clone(),
        None => location
            .path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned(),
    };
    fs::create_dir_all(&opts.dir).await?;
    let candidate = opts.dir.join(filename::sanitize(&name));
    let (target, _claim, _) = engine::choose_target(&candidate, &opts.url, None, &None);
    progress.set_path(&target);
    State::marker(&opts.url).save(&target).await?;

    let mut failures = 0;
    loop {
        let attempt = tokio::select! {
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            attempt = transfer(&location, opts, &target, progress) => attempt,
        };
        match attempt {
            Ok(()) => break,
            Err(Failure::Fatal(error)) => {
                // Nothing was received: leave no trace of the attempt.
                let part = engine::part_path(&target);
                if fs::metadata(&part).await.map_or(true, |m| m.len() == 0) {
                    engine::remove_partial(&target);
                }
                return Err(error);
            }
            Err(Failure::Retry(reason)) => {
                failures += 1;
                if failures >= MAX_FAILURES {
                    return Err(Error::Ftp(reason));
                }
                tokio::select! {
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    _ = tokio::time::sleep(engine::backoff(failures)) => {}
                }
            }
        }
    }
    fs::rename(engine::part_path(&target), &target).await?;
    let _ = fs::remove_file(engine::state_path(&target)).await;
    Ok(target)
}

/// One connection's worth of work: continues the partial file from where it
/// stops. Dropping this future closes the connection.
async fn transfer(
    location: &Location,
    opts: &DownloadOptions,
    target: &std::path::Path,
    progress: &Progress,
) -> std::result::Result<(), Failure> {
    let mut ftp = connect(location).await?;
    // Not every server knows SIZE; without it the end of the data is trusted.
    let total = ftp.size(&location.path).await.ok().map(|size| size as u64);

    let part = engine::part_path(target);
    let mut file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&part)
        .await?;
    let mut offset = file.metadata().await?.len();
    if total.is_some_and(|total| offset > total) {
        // Not a piece of this file: start again.
        file.set_len(0).await?;
        offset = 0;
    }
    file.seek(SeekFrom::Start(offset)).await?;
    progress.set_downloaded(offset);
    if let Some(total) = total {
        progress.set_total(total);
    }
    if total == Some(offset) && offset > 0 {
        return Ok(());
    }

    ftp.resume_transfer(offset as usize).await?;
    let mut stream = match ftp.retr_as_stream(&location.path).await {
        Ok(stream) => stream,
        Err(FtpError::UnexpectedResponse(_)) if offset > 0 => {
            // Probably a server that cannot resume: next time, from the start.
            file.set_len(0).await?;
            return Err(Failure::Retry("the server cannot resume a transfer".into()));
        }
        Err(error) => return Err(error.into()),
    };
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = timeout(STALL_TIMEOUT, stream.read(&mut buffer))
            .await
            .map_err(|_| Failure::Retry("the server stopped sending".into()))?
            .map_err(|error| Failure::Retry(error.to_string()))?;
        if read == 0 {
            break;
        }
        if let Some(limiter) = &opts.limiter {
            limiter.acquire(read as u64).await;
        }
        file.write_all(&buffer[..read]).await?;
        offset += read as u64;
        progress.add(read as u64);
    }
    file.flush().await?;
    drop(stream);
    let _ = timeout(Duration::from_secs(5), ftp.quit()).await;
    match total {
        Some(total) if offset < total => Err(Failure::Retry("the connection was cut".into())),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ftp_addresses() {
        assert!(is_ftp("FTP://host/a") && !is_ftp("https://host/a") && !is_ftp("ftp"));
        assert_eq!(
            locate("ftp://ftp.example.org/pub/My%20file.iso").unwrap(),
            Location {
                host: "ftp.example.org".into(),
                port: 21,
                security: Security::None,
                user: "anonymous".into(),
                password: "anonymous@".into(),
                path: "pub/My file.iso".into(),
            }
        );
        let private = locate("ftp://jo%40home:p%3Ass@10.0.0.2:2121/a.bin").unwrap();
        assert_eq!(
            (
                private.user.as_str(),
                private.password.as_str(),
                private.port
            ),
            ("jo@home", "p:ss", 2121)
        );
        assert!(is_ftp("ftps://host/a") && is_ftp("ftpes://host/a") && !is_ftp("sftp://host/a"));
        let security = |url| locate(url).unwrap().security;
        assert_eq!(security("ftps://host/a"), Security::Explicit);
        assert_eq!(security("ftpes://host:2121/a"), Security::Explicit);
        assert_eq!(security("ftps://host:990/a"), Security::Implicit);
        assert!(locate("ftp://host/").is_err());
        assert!(locate("ftp://host/folder/").is_err());
    }
}
