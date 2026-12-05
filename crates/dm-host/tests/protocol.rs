//! Drives the real program the way a browser does: framed JSON on its pipes.

use std::io::{Read, Write};
use std::process::{Command, Stdio};

fn framed(json: &str) -> Vec<u8> {
    [&(json.len() as u32).to_ne_bytes()[..], json.as_bytes()].concat()
}

#[test]
fn speaks_native_messaging_over_its_pipes() {
    let data = tempfile::tempdir().unwrap();
    let mut host = Command::new(env!("CARGO_BIN_EXE_supertelechargeur-host"))
        // Browsers pass the calling extension as an argument.
        .arg("chrome-extension://ihalnhhlbcmiepnloapnffbiefafiipa/")
        .env("SUPERTELECHARGEUR_DATA_DIR", data.path())
        .env("SUPERTELECHARGEUR_NO_LAUNCH", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdin = host.stdin.take().unwrap();
    stdin.write_all(&framed(r#"{"type":"ping"}"#)).unwrap();
    stdin
        .write_all(&framed(
            r#"{"type":"add","url":"https://example.org/file.zip","headers":[["Cookie","a=b"]]}"#,
        ))
        .unwrap();
    drop(stdin);

    let mut output = Vec::new();
    host.stdout
        .take()
        .unwrap()
        .read_to_end(&mut output)
        .unwrap();
    assert!(host.wait().unwrap().success());

    let mut replies = Vec::new();
    let mut rest = &output[..];
    while !rest.is_empty() {
        let length = u32::from_ne_bytes(rest[..4].try_into().unwrap()) as usize;
        replies.push(String::from_utf8(rest[4..4 + length].to_vec()).unwrap());
        rest = &rest[4 + length..];
    }
    assert_eq!(replies.len(), 2, "{replies:?}");
    assert!(
        replies[0].contains(r#""ok":true"#) && replies[0].contains("SuperTéléchargeur"),
        "{}",
        replies[0]
    );
    assert!(
        replies[1].contains(r#""ok":true"#) && replies[1].contains(r#""id":1"#),
        "{}",
        replies[1]
    );
    assert!(data.path().join("downloads.db").exists());
}
