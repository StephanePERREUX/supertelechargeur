//! The command a user can have run on every finished download (a virus scan,
//! a script that files it away...). The command is started directly, never
//! through a shell, so nothing in a file's name can be mistaken for syntax.

use std::path::Path;
use std::process::{Command, Stdio};

/// Stands for the finished file in a command.
pub const FILE_PLACEHOLDER: &str = "{file}";

/// Splits a command line into words. Double quotes keep spaces inside a
/// word; backslashes are ordinary characters, as Windows paths need.
fn split(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let (mut quoted, mut started) = (false, false);
    for c in line.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            c => {
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push(word);
    }
    words
}

/// The program and arguments `template` stands for once `file` is finished:
/// `{file}` becomes its path, which goes last when the template has none.
fn words(template: &str, file: &Path) -> Vec<String> {
    let path = file.to_string_lossy();
    let mut words = split(template);
    if words.is_empty() {
        return words;
    }
    if words.iter().any(|word| word.contains(FILE_PLACEHOLDER)) {
        for word in &mut words {
            *word = word.replace(FILE_PLACEHOLDER, &path);
        }
    } else {
        words.push(path.into_owned());
    }
    words
}

/// Starts the command for `file` and lets it run on its own. An empty
/// template does nothing.
pub(crate) fn run(template: &str, file: &Path) -> std::io::Result<()> {
    let words = words(template, file);
    let Some((program, arguments)) = words.split_first() else {
        return Ok(());
    };
    let mut command = Command::new(program);
    command
        .args(arguments)
        .env("SUPERTELECHARGEUR_FILE", file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(folder) = file.parent() {
        command.current_dir(folder);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = command.spawn()?;
    // Collect it when it ends, so it does not linger as a zombie.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_the_command_line() {
        assert_eq!(split("  scan   --quick  "), ["scan", "--quick"]);
        assert_eq!(
            split(r#""C:\Program Files\AV\scan.exe" /q "a b""#),
            [r"C:\Program Files\AV\scan.exe", "/q", "a b"]
        );
        assert_eq!(split(r#"tool "" x"#), ["tool", "", "x"]);
        assert!(split("   ").is_empty());

        let file = Path::new("My file; rm -rf.zip");
        assert_eq!(words("scan", file), ["scan", "My file; rm -rf.zip"]);
        assert_eq!(
            words("mv {file} --to=/x/{file}.bak", file),
            [
                "mv",
                "My file; rm -rf.zip",
                "--to=/x/My file; rm -rf.zip.bak"
            ]
        );
        assert!(words("", file).is_empty());
    }
}
