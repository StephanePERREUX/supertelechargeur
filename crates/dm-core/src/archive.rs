//! Unpacking a downloaded archive into a folder next to it. ZIP files are
//! read here; RAR and 7z are left to a program already on the computer
//! (7-Zip, unrar, or the system's `tar` where it reads them).

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::engine::{Error, Result};

/// Whether `path` is an archive [`extract`] knows how to unpack.
pub fn is_archive(path: &Path) -> bool {
    matches!(extension(path).as_deref(), Some("zip" | "rar" | "7z"))
}

fn extension(path: &Path) -> Option<String> {
    Some(path.extension()?.to_str()?.to_ascii_lowercase())
}

fn failed(error: impl std::fmt::Display) -> Error {
    Error::Archive(error.to_string())
}

/// Unpacks `archive` into a new folder beside it, named after it, and
/// returns that folder. Nothing already there is overwritten. This blocks
/// until it is done.
pub fn extract(archive: &Path) -> Result<PathBuf> {
    let folder = fresh_folder(archive)?;
    let outcome = match extension(archive).as_deref() {
        Some("zip") => unzip(archive, &folder),
        _ => with_a_program(archive, &folder),
    };
    match outcome {
        Ok(()) => Ok(folder),
        Err(error) => {
            // Half an archive is worse than none.
            let _ = std::fs::remove_dir_all(&folder);
            Err(error)
        }
    }
}

/// Creates `film/` for `film.zip`, or `film (1)/` when that is taken.
fn fresh_folder(archive: &Path) -> Result<PathBuf> {
    let parent = archive.parent().unwrap_or(Path::new("."));
    let stem = archive
        .file_stem()
        .ok_or_else(|| failed("the archive has no name"))?
        .to_string_lossy();
    for attempt in 0..1000 {
        let name = match attempt {
            0 => stem.to_string(),
            n => format!("{stem} ({n})"),
        };
        match std::fs::create_dir(parent.join(&name)) {
            Ok(()) => return Ok(parent.join(name)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error.into()),
        }
    }
    Err(failed("no free folder name"))
}

fn unzip(archive: &Path, folder: &Path) -> Result<()> {
    let file = std::fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).map_err(failed)?;
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index).map_err(failed)?;
        // A name that would land outside the folder is refused outright.
        let inside = entry
            .enclosed_name()
            .ok_or_else(|| failed("a file name in it points outside the folder"))?;
        let target = folder.join(inside);
        if entry.is_dir() {
            std::fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out = std::fs::File::create(&target)?;
        std::io::copy(&mut entry, &mut out).map_err(failed)?;
    }
    Ok(())
}

/// A program that may be able to unpack, and how to ask it.
struct Tool {
    program: PathBuf,
    arguments: fn(&Path, &Path) -> Vec<std::ffi::OsString>,
}

fn seven_zip(archive: &Path, folder: &Path) -> Vec<std::ffi::OsString> {
    let mut output = std::ffi::OsString::from("-o");
    output.push(folder);
    vec!["x".into(), "-y".into(), output, archive.into()]
}

fn unrar(archive: &Path, folder: &Path) -> Vec<std::ffi::OsString> {
    // The trailing separator is what tells unrar this is a folder.
    let mut output = folder.as_os_str().to_owned();
    output.push(std::path::MAIN_SEPARATOR_STR);
    vec!["x".into(), "-y".into(), archive.into(), output]
}

fn tar(archive: &Path, folder: &Path) -> Vec<std::ffi::OsString> {
    vec!["-xf".into(), archive.into(), "-C".into(), folder.into()]
}

/// The programs worth trying, best first. Those that are not installed
/// simply fail to start.
fn tools(archive: &Path) -> Vec<Tool> {
    let mut tools = Vec::new();
    let mut add = |program: PathBuf, arguments| tools.push(Tool { program, arguments });
    let program_files = ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from);
    for name in ["7z", "7zz", "7za"] {
        add(name.into(), seven_zip as fn(&Path, &Path) -> _);
    }
    for folder in program_files.clone() {
        add(folder.join("7-Zip").join("7z.exe"), seven_zip);
    }
    if extension(archive).as_deref() == Some("rar") {
        add("unrar".into(), unrar);
        for folder in program_files {
            add(folder.join("WinRAR").join("UnRAR.exe"), unrar);
        }
    }
    // Windows' own tar reads these formats; another `tar` found first on
    // the PATH (GNU tar) would not.
    match std::env::var_os("SystemRoot") {
        Some(windows) if cfg!(windows) => {
            add(PathBuf::from(windows).join("System32").join("tar.exe"), tar)
        }
        _ => {
            add("bsdtar".into(), tar);
            if cfg!(target_os = "macos") {
                add("tar".into(), tar);
            }
        }
    }
    tools
}

fn with_a_program(archive: &Path, folder: &Path) -> Result<()> {
    let mut last = None;
    for tool in tools(archive) {
        let mut command = Command::new(&tool.program);
        command
            .args((tool.arguments)(archive, folder))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        // Not installed: on to the next one.
        let Ok(output) = command.output() else {
            continue;
        };
        if output.status.success() {
            return Ok(());
        }
        let said = String::from_utf8_lossy(&output.stderr);
        let said = said.lines().rev().find(|line| !line.trim().is_empty());
        last = Some(
            said.unwrap_or("the program reported a failure")
                .trim()
                .to_owned(),
        );
        // Whatever it left must not be mixed with the next attempt.
        let _ = std::fs::remove_dir_all(folder);
        std::fs::create_dir(folder)?;
    }
    Err(failed(last.unwrap_or_else(|| {
        "no program found for this kind of archive; install 7-Zip".to_owned()
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_with(path: &Path, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in files {
            zip.start_file(*name, options).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn zip_is_unpacked_beside_itself_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("Photos.ZIP");
        let big = vec![7u8; 300_000];
        zip_with(&archive, &[("a.txt", b"hello"), ("sub/deep/b.bin", &big)]);
        assert!(is_archive(&archive) && !is_archive(Path::new("film.mkv")));

        let folder = extract(&archive).unwrap();
        assert_eq!(folder, dir.path().join("Photos"));
        assert_eq!(std::fs::read(folder.join("a.txt")).unwrap(), b"hello");
        assert_eq!(std::fs::read(folder.join("sub/deep/b.bin")).unwrap(), big);

        std::fs::write(folder.join("a.txt"), "edited").unwrap();
        assert_eq!(extract(&archive).unwrap(), dir.path().join("Photos (1)"));
        assert_eq!(std::fs::read(folder.join("a.txt")).unwrap(), b"edited");
    }

    #[test]
    fn names_that_escape_the_folder_and_broken_archives_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("inner");
        std::fs::create_dir(&inner).unwrap();
        let archive = inner.join("trap.zip");
        zip_with(
            &archive,
            &[("ok.txt", b"fine"), ("../../evil.txt", b"gotcha")],
        );
        let error = extract(&archive).unwrap_err().to_string();
        assert!(error.starts_with("cannot extract the archive: "), "{error}");
        assert!(!dir.path().join("evil.txt").exists());
        assert!(!dir.path().parent().unwrap().join("evil.txt").exists());
        assert!(
            !inner.join("trap").exists(),
            "a half-unpacked folder was left"
        );

        let broken = inner.join("broken.zip");
        std::fs::write(&broken, b"this is not a zip").unwrap();
        assert!(extract(&broken).is_err());
        assert!(!inner.join("broken").exists());
    }

    /// Needs 7-Zip to make the archive, so it only runs where that is installed.
    #[test]
    fn seven_zip_archives_go_through_an_installed_program() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note.txt"), "bonjour").unwrap();
        let archive = dir.path().join("Notes.7z");
        let made = tools(&archive).into_iter().any(|tool| {
            tool.program.to_string_lossy().contains('7')
                && Command::new(&tool.program)
                    .arg("a")
                    .arg(&archive)
                    .arg(dir.path().join("note.txt"))
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
        });
        if !made {
            eprintln!("7-Zip is not installed: skipped");
            return;
        }
        let folder = extract(&archive).unwrap();
        assert_eq!(folder, dir.path().join("Notes"));
        assert_eq!(std::fs::read(folder.join("note.txt")).unwrap(), b"bonjour");

        // Not an archive at all, whatever its name says.
        let fake = dir.path().join("fake.rar");
        std::fs::write(&fake, b"nothing of the kind").unwrap();
        assert!(extract(&fake).is_err());
        assert!(!dir.path().join("fake").exists());
    }
}
