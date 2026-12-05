//! Registering the host with browsers. Each browser looks for a small JSON
//! manifest naming this program and the extensions allowed to call it: in the
//! registry on Windows, in a per-browser folder on macOS and Linux.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::json;

pub const HOST_NAME: &str = "com.supertelechargeur.host";
/// Id of the unpacked extension, fixed by the `key` in its manifest. A build
/// published on a store gets another id: pass it with `--chrome-id`.
pub const CHROME_DEV_ID: &str = "ihalnhhlbcmiepnloapnffbiefafiipa";
/// Ids the extension was given by the stores (Chrome Web Store, Edge
/// Add-ons), accepted without `--chrome-id`. Add each one once known.
pub const CHROME_STORE_IDS: &[&str] = &[];
/// `browser_specific_settings.gecko.id` in the extension manifest.
pub const FIREFOX_ID: &str = "supertelechargeur@supertelechargeur.local";

pub const USAGE: &str = "\
supertelechargeur-host: bridge between the SuperTéléchargeur browser extension and the app

  supertelechargeur-host install [--chrome-id ID]... [--dry-run]
      Register with Chrome, Edge, Chromium, Brave and Firefox for this user.
      --chrome-id allows one more Chromium extension id (repeatable).
  supertelechargeur-host uninstall [--dry-run]
      Remove that registration.

Run install again after moving this program: browsers record its path.";

#[derive(Clone, Copy, PartialEq)]
pub enum Action {
    Install,
    Uninstall,
}

/// One browser to register with.
#[derive(Debug, PartialEq)]
struct Target {
    browser: &'static str,
    manifest: PathBuf,
    /// Windows only: the key whose default value points at the manifest.
    registry_key: Option<String>,
    firefox: bool,
}

pub fn run(args: &[String], action: Action) -> Result<(), String> {
    let mut dry_run = false;
    let mut chrome_ids = vec![CHROME_DEV_ID.to_owned()];
    chrome_ids.extend(CHROME_STORE_IDS.iter().map(|id| (*id).to_owned()));
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--chrome-id" => {
                let id = args.next().ok_or("--chrome-id needs a value")?;
                if id.len() != 32 || !id.bytes().all(|b| (b'a'..=b'p').contains(&b)) {
                    return Err(format!("\"{id}\" is not a Chromium extension id"));
                }
                chrome_ids.push(id.clone());
            }
            other => return Err(format!("unknown option \"{other}\"\n\n{USAGE}")),
        }
    }

    let host = std::env::current_exe().map_err(|e| format!("cannot locate this program: {e}"))?;
    let targets = if cfg!(windows) {
        windows_targets(&dm_core::data_dir())
    } else {
        let home = dirs::home_dir().ok_or("cannot find the home folder")?;
        unix_targets(&home, cfg!(target_os = "macos"))
    };
    if targets.is_empty() {
        return Err("no supported browser found for this user".into());
    }

    let prefix = if dry_run { "would " } else { "" };
    for target in &targets {
        match action {
            Action::Install => {
                println!(
                    "{}: {prefix}write {}",
                    target.browser,
                    target.manifest.display()
                );
                if !dry_run {
                    let manifest = manifest(&host, target.firefox, &chrome_ids);
                    write(&target.manifest, &manifest)?;
                }
                if let Some(key) = &target.registry_key {
                    println!("{}: {prefix}set registry key {key}", target.browser);
                    if !dry_run {
                        let manifest = target.manifest.to_string_lossy();
                        reg(&["add", key, "/ve", "/t", "REG_SZ", "/d", &manifest, "/f"])?;
                    }
                }
            }
            Action::Uninstall => {
                println!(
                    "{}: {prefix}remove {}",
                    target.browser,
                    target.manifest.display()
                );
                if !dry_run {
                    let _ = std::fs::remove_file(&target.manifest);
                }
                if let Some(key) = &target.registry_key {
                    println!("{}: {prefix}delete registry key {key}", target.browser);
                    if !dry_run {
                        // Failing because the key is already gone is fine.
                        let _ = reg(&["delete", key, "/f"]);
                    }
                }
            }
        }
    }
    Ok(())
}

fn manifest(host: &Path, firefox: bool, chrome_ids: &[String]) -> String {
    let mut manifest = json!({
        "name": HOST_NAME,
        "description": "Sends downloads from the browser to SuperTéléchargeur",
        "path": host,
        "type": "stdio",
    });
    if firefox {
        manifest["allowed_extensions"] = json!([FIREFOX_ID]);
    } else {
        let origins: Vec<String> = chrome_ids
            .iter()
            .map(|id| format!("chrome-extension://{id}/"))
            .collect();
        manifest["allowed_origins"] = json!(origins);
    }
    serde_json::to_string_pretty(&manifest).expect("a manifest is always serialisable")
}

fn write(path: &Path, content: &str) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    std::fs::write(path, content).map_err(failed)
}

fn reg(args: &[&str]) -> Result<(), String> {
    let output = Command::new("reg")
        .args(args)
        .output()
        .map_err(|e| format!("cannot run reg.exe: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "reg {} failed: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// Registry keys are harmless for browsers that are not installed, so every
/// supported browser is registered.
fn windows_targets(data_dir: &Path) -> Vec<Target> {
    let folder = data_dir.join("native-messaging");
    let chromium = [
        ("Chrome", r"Google\Chrome"),
        ("Edge", r"Microsoft\Edge"),
        ("Chromium", "Chromium"),
        ("Brave", r"BraveSoftware\Brave-Browser"),
    ];
    let mut targets: Vec<Target> = chromium
        .into_iter()
        .map(|(browser, vendor)| Target {
            browser,
            manifest: folder.join("chromium").join(format!("{HOST_NAME}.json")),
            registry_key: Some(format!(
                r"HKCU\Software\{vendor}\NativeMessagingHosts\{HOST_NAME}"
            )),
            firefox: false,
        })
        .collect();
    targets.push(Target {
        browser: "Firefox",
        manifest: folder.join("firefox").join(format!("{HOST_NAME}.json")),
        registry_key: Some(format!(
            r"HKCU\Software\Mozilla\NativeMessagingHosts\{HOST_NAME}"
        )),
        firefox: true,
    });
    targets
}

/// Only browsers whose profile folder exists, to avoid littering the home
/// folder with configuration for browsers that are not there.
fn unix_targets(home: &Path, macos: bool) -> Vec<Target> {
    // Where profiles live, then (browser, profile folder, firefox), then the
    // name Firefox gives its folder of host manifests.
    type Browsers = [(&'static str, &'static str, bool); 5];
    let (root, browsers, firefox_hosts): (&str, Browsers, &str) = if macos {
        (
            "Library/Application Support",
            [
                ("Chrome", "Google/Chrome", false),
                ("Edge", "Microsoft Edge", false),
                ("Chromium", "Chromium", false),
                ("Brave", "BraveSoftware/Brave-Browser", false),
                ("Firefox", "Mozilla", true),
            ],
            "NativeMessagingHosts",
        )
    } else {
        (
            "",
            [
                ("Chrome", ".config/google-chrome", false),
                ("Edge", ".config/microsoft-edge", false),
                ("Chromium", ".config/chromium", false),
                ("Brave", ".config/BraveSoftware/Brave-Browser", false),
                ("Firefox", ".mozilla", true),
            ],
            "native-messaging-hosts",
        )
    };
    browsers
        .into_iter()
        .map(|(browser, profile, firefox)| (browser, home.join(root).join(profile), firefox))
        .filter(|(_, profile, _)| profile.is_dir())
        .map(|(browser, profile, firefox)| Target {
            browser,
            manifest: profile
                .join(if firefox {
                    firefox_hosts
                } else {
                    "NativeMessagingHosts"
                })
                .join(format!("{HOST_NAME}.json")),
            registry_key: None,
            firefox,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_name_the_right_extensions() {
        let host = Path::new("/opt/supertelechargeur/supertelechargeur-host");
        let ids = [CHROME_DEV_ID.to_owned(), "a".repeat(32)];

        let chromium: serde_json::Value =
            serde_json::from_str(&manifest(host, false, &ids)).unwrap();
        assert_eq!(chromium["name"], HOST_NAME);
        assert_eq!(chromium["type"], "stdio");
        assert_eq!(
            chromium["path"],
            "/opt/supertelechargeur/supertelechargeur-host"
        );
        assert_eq!(
            chromium["allowed_origins"],
            json!([
                format!("chrome-extension://{CHROME_DEV_ID}/"),
                format!("chrome-extension://{}/", "a".repeat(32)),
            ])
        );
        assert!(chromium.get("allowed_extensions").is_none());

        let firefox: serde_json::Value = serde_json::from_str(&manifest(host, true, &ids)).unwrap();
        assert_eq!(firefox["allowed_extensions"], json!([FIREFOX_ID]));
        assert!(firefox.get("allowed_origins").is_none());
    }

    #[test]
    fn unix_registration_only_covers_installed_browsers() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(home.path().join(".config/chromium")).unwrap();
        std::fs::create_dir_all(home.path().join(".mozilla")).unwrap();

        let targets = unix_targets(home.path(), false);

        let found: Vec<(&str, PathBuf)> = targets
            .iter()
            .map(|t| (t.browser, t.manifest.clone()))
            .collect();
        assert_eq!(
            found,
            [
                (
                    "Chromium",
                    home.path().join(
                        ".config/chromium/NativeMessagingHosts/com.supertelechargeur.host.json"
                    )
                ),
                (
                    "Firefox",
                    home.path()
                        .join(".mozilla/native-messaging-hosts/com.supertelechargeur.host.json")
                ),
            ]
        );
        assert!(targets[1].firefox && !targets[0].firefox);

        let mac = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(mac.path().join("Library/Application Support/Google/Chrome"))
            .unwrap();
        let targets = unix_targets(mac.path(), true);
        assert_eq!(targets.len(), 1);
        assert_eq!(
            targets[0].manifest,
            mac.path().join(
                "Library/Application Support/Google/Chrome/NativeMessagingHosts/com.supertelechargeur.host.json"
            )
        );
    }

    #[test]
    fn windows_registration_covers_every_browser() {
        let targets = windows_targets(Path::new("data"));
        assert_eq!(targets.len(), 5);
        assert_eq!(
            targets[0].registry_key.as_deref(),
            Some(r"HKCU\Software\Google\Chrome\NativeMessagingHosts\com.supertelechargeur.host")
        );
        assert!(targets[4].firefox);
        assert_ne!(targets[0].manifest, targets[4].manifest);
    }
}
