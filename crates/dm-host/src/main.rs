//! Native-messaging host: the small program browsers start when the extension
//! has a download to hand over. It drops the download in the queue database,
//! makes sure the app is running, and answers.
//!
//! `supertelechargeur-host install` registers it with the browsers found on this
//! machine; without arguments it speaks the native-messaging protocol.

mod install;

use std::io::{self, Read, Write};
use std::path::Path;
use std::process::ExitCode;

use dm_core::NewDownload;
use serde::Deserialize;
use serde_json::{Value, json};

/// Browsers refuse larger messages from an extension anyway.
const MAX_MESSAGE: usize = 1024 * 1024;
/// The only request headers the extension may set.
const ALLOWED_HEADERS: [&str; 4] = ["cookie", "referer", "user-agent", "authorization"];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let outcome = match args.first().map(String::as_str) {
        Some("install") => install::run(&args[1..], install::Action::Install),
        Some("uninstall") => install::run(&args[1..], install::Action::Uninstall),
        Some("-h" | "--help" | "help") => {
            println!("{}", install::USAGE);
            Ok(())
        }
        // Browsers pass arguments of their own (the calling extension).
        _ => {
            let launch = std::env::var_os("SUPERTELECHARGEUR_NO_LAUNCH").is_none();
            serve(
                io::stdin().lock(),
                io::stdout().lock(),
                &dm_core::database_path(),
                launch,
            )
            .map_err(|e| e.to_string())
        }
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("supertelechargeur-host: {error}");
            ExitCode::FAILURE
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Request {
    Ping,
    Add {
        url: String,
        #[serde(default)]
        file_name: Option<String>,
        #[serde(default)]
        headers: Vec<(String, String)>,
    },
}

/// Answers every message until the browser closes the pipe.
fn serve(mut input: impl Read, mut output: impl Write, db: &Path, launch: bool) -> io::Result<()> {
    while let Some(message) = read_message(&mut input)? {
        let reply = handle(&message, db, launch);
        write_message(&mut output, &reply)?;
    }
    Ok(())
}

/// A message is a native-endian 32-bit length followed by that much JSON.
fn read_message(input: &mut impl Read) -> io::Result<Option<Vec<u8>>> {
    let mut length = [0u8; 4];
    match input.read_exact(&mut length) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let length = u32::from_ne_bytes(length) as usize;
    if length > MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too large",
        ));
    }
    let mut message = vec![0u8; length];
    input.read_exact(&mut message)?;
    Ok(Some(message))
}

fn write_message(output: &mut impl Write, reply: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(reply)?;
    output.write_all(&(bytes.len() as u32).to_ne_bytes())?;
    output.write_all(&bytes)?;
    output.flush()
}

fn handle(message: &[u8], db: &Path, launch: bool) -> Value {
    let failure = |error: String| json!({ "ok": false, "error": error });
    let request = match serde_json::from_slice::<Request>(message) {
        Ok(request) => request,
        Err(error) => return failure(format!("unreadable message: {error}")),
    };
    match request {
        Request::Ping => json!({
            "ok": true,
            "name": dm_core::APP_NAME,
            "version": env!("CARGO_PKG_VERSION"),
        }),
        Request::Add {
            url,
            file_name,
            headers,
        } => {
            let url = url.trim().to_owned();
            let known = [
                "http://", "https://", "ftp://", "ftps://", "ftpes://", "magnet:?",
            ];
            if !known.iter().any(|scheme| url.starts_with(scheme)) {
                return failure("only http, https, ftp and magnet links can be downloaded".into());
            }
            let request = NewDownload {
                url,
                file_name: file_name.filter(|name| !name.trim().is_empty()),
                headers: headers.into_iter().filter(is_safe_header).collect(),
                ..NewDownload::default()
            };
            match dm_core::enqueue(db, request) {
                Ok(id) => json!({ "ok": true, "id": id, "app_started": launch && launch_app() }),
                Err(error) => failure(format!("cannot queue the download: {error}")),
            }
        }
    }
}

fn is_safe_header((name, value): &(String, String)) -> bool {
    ALLOWED_HEADERS.contains(&name.to_ascii_lowercase().as_str())
        && !value.contains(['\r', '\n'])
        && !value.is_empty()
}

/// Starts the app that sits next to this program. If it is already running,
/// the new instance exits at once, so no check is needed here.
fn launch_app() -> bool {
    let Ok(me) = std::env::current_exe() else {
        return false;
    };
    let app = me.with_file_name(format!("supertelechargeur{}", std::env::consts::EXE_SUFFIX));
    if !app.exists() {
        return false;
    }
    let command = || {
        let mut command = std::process::Command::new(&app);
        // The app must not inherit the pipes the browser is listening on.
        command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        command
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        keep_pipes_private();
        // Firefox kills the host's whole job when the message is answered;
        // breaking away lets the app outlive it. Not every job allows that.
        if command()
            .creation_flags(CREATE_NO_WINDOW | CREATE_BREAKAWAY_FROM_JOB)
            .spawn()
            .is_ok()
        {
            return true;
        }
        command().creation_flags(CREATE_NO_WINDOW).spawn().is_ok()
    }
    #[cfg(not(windows))]
    {
        command().spawn().is_ok()
    }
}

/// Windows hands every inheritable handle to a child process, whatever its
/// own standard streams are set to. Ours are the browser's pipes: an app
/// holding them would keep the browser waiting on a host that is long gone.
#[cfg(windows)]
fn keep_pipes_private() {
    use std::os::windows::io::AsRawHandle;
    const HANDLE_FLAG_INHERIT: u32 = 1;
    unsafe extern "system" {
        fn SetHandleInformation(handle: *mut std::ffi::c_void, mask: u32, flags: u32) -> i32;
    }
    let handles = [
        io::stdin().as_raw_handle(),
        io::stdout().as_raw_handle(),
        io::stderr().as_raw_handle(),
    ];
    for handle in handles {
        // SAFETY: the handles are this process's own standard streams, valid
        // for its whole life; clearing a flag on them cannot invalidate them.
        // A failure (no such stream) leaves things as they were.
        unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn framed(value: Value) -> Vec<u8> {
        let mut bytes = Vec::new();
        write_message(&mut bytes, &value).unwrap();
        bytes
    }

    fn replies(mut bytes: &[u8]) -> Vec<Value> {
        let mut replies = Vec::new();
        while let Some(message) = read_message(&mut bytes).unwrap() {
            replies.push(serde_json::from_slice(&message).unwrap());
        }
        replies
    }

    #[test]
    fn answers_each_message_and_queues_downloads() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("queue.db");
        let input = [
            framed(json!({ "type": "ping" })),
            framed(json!({
                "type": "add",
                "url": "https://example.org/a.zip",
                "headers": [["Cookie", "a=b"], ["Host", "evil"], ["Referer", "x\r\ny"]],
            })),
            framed(json!({ "type": "add", "url": "file:///etc/passwd" })),
            framed(json!({ "type": "launch-missiles" })),
        ]
        .concat();
        let mut output = Vec::new();

        serve(&input[..], &mut output, &db, false).unwrap();

        let replies = replies(&output);
        assert_eq!(replies.len(), 4);
        assert_eq!(replies[0]["ok"], true);
        assert_eq!(replies[0]["name"], dm_core::APP_NAME);
        assert_eq!(
            replies[1],
            json!({ "ok": true, "id": 1, "app_started": false })
        );
        assert_eq!(replies[2]["ok"], false);
        assert_eq!(replies[3]["ok"], false);
        // The same link again, while it is still waiting: not queued twice.
        let again = NewDownload {
            url: "https://example.org/a.zip".into(),
            ..NewDownload::default()
        };
        assert_eq!(dm_core::enqueue(&db, again).unwrap(), 1);
        // Exactly one download reached the queue: the next id is 2.
        let next = dm_core::enqueue(
            &db,
            NewDownload {
                url: "https://example.org/b.zip".into(),
                ..NewDownload::default()
            },
        );
        assert_eq!(next.unwrap(), 2);
    }

    #[test]
    fn only_harmless_headers_pass() {
        let header = |name: &str, value: &str| (name.to_owned(), value.to_owned());
        assert!(is_safe_header(&header("Cookie", "a=b; c=d")));
        assert!(is_safe_header(&header("user-agent", "Mozilla/5.0")));
        assert!(!is_safe_header(&header("Host", "example.org")));
        assert!(!is_safe_header(&header("Cookie", "a=b\r\nHost: x")));
        assert!(!is_safe_header(&header("Referer", "")));
    }

    #[test]
    fn oversized_and_truncated_messages_are_errors() {
        let huge = (MAX_MESSAGE as u32 + 1).to_ne_bytes();
        assert!(read_message(&mut &huge[..]).is_err());
        let truncated = [&5u32.to_ne_bytes()[..], b"ab"].concat();
        assert!(read_message(&mut &truncated[..]).is_err());
        assert!(read_message(&mut &b""[..]).unwrap().is_none());
    }
}
