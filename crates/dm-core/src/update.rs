//! Looks for a newer version among the releases published on GitHub.

use reqwest::{Client, StatusCode};
use serde::Deserialize;

use crate::engine::{Error, Result};

/// Where every version can be downloaded by hand.
pub const RELEASES_PAGE: &str = "https://github.com/StephanePERREUX/supertelechargeur/releases";
const LATEST_RELEASE: &str =
    "https://api.github.com/repos/StephanePERREUX/supertelechargeur/releases/latest";

/// A version newer than the one running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Update {
    /// Without the leading `v` of the tag.
    pub version: String,
    /// The page that presents it.
    pub page: String,
    /// The installer for this kind of computer, when one was published.
    pub installer: Option<Installer>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installer {
    pub url: String,
    pub file_name: String,
    /// Its SHA-256 in hexadecimal, when the release announces it.
    pub sha256: Option<String>,
}

/// The address asked for the latest release. `SUPERTELECHARGEUR_UPDATE_URL`
/// replaces it, for tests and for builds published elsewhere.
pub fn update_url() -> String {
    std::env::var("SUPERTELECHARGEUR_UPDATE_URL").unwrap_or_else(|_| LATEST_RELEASE.to_owned())
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
}

/// Asks `url` (see [`update_url`]) for the latest release and returns it
/// when it is newer than `current`. No release at all is not an error.
pub async fn check_update(client: &Client, url: &str, current: &str) -> Result<Option<Update>> {
    let response = client
        .get(url)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await?;
    if response.status() == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !response.status().is_success() {
        return Err(Error::Status(response.status()));
    }
    let body = response.bytes().await?;
    let release: Release = serde_json::from_slice(&body)
        .map_err(|error| Error::Update(format!("unreadable answer: {error}")))?;
    // A release served over HTTPS must not send people to a plain address.
    let trusted = |link: &str| link.starts_with("https://") || !url.starts_with("https://");
    Ok(newer(&release, current, &trusted))
}

fn newer(release: &Release, current: &str, trusted: &dyn Fn(&str) -> bool) -> Option<Update> {
    let version = release.tag_name.trim_start_matches(['v', 'V']);
    if numbers(version)? <= numbers(current)? {
        return None;
    }
    let installer = release
        .assets
        .iter()
        .find(|asset| is_installer(&asset.name) && trusted(&asset.browser_download_url))
        .map(|asset| Installer {
            url: asset.browser_download_url.clone(),
            file_name: asset.name.clone(),
            sha256: asset
                .digest
                .as_deref()
                .and_then(|digest| digest.strip_prefix("sha256:"))
                .map(str::to_owned),
        });
    Some(Update {
        version: version.to_owned(),
        page: match trusted(&release.html_url) && !release.html_url.is_empty() {
            true => release.html_url.clone(),
            false => RELEASES_PAGE.to_owned(),
        },
        installer,
    })
}

/// `1.12.3` as numbers that compare the way versions do. What follows a
/// dash (`-beta`) is ignored.
fn numbers(version: &str) -> Option<Vec<u64>> {
    let plain = version.split(['-', '+']).next()?;
    plain.split('.').map(|part| part.parse().ok()).collect()
}

/// Whether `name` is the installer this computer can run. Elsewhere the
/// release page is where to go.
fn is_installer(name: &str) -> bool {
    cfg!(all(windows, target_arch = "x86_64"))
        && name
            .to_ascii_lowercase()
            .ends_with("-windows-x64-setup.exe")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, assets: &[(&str, &str)]) -> Release {
        Release {
            tag_name: tag.to_owned(),
            html_url: format!("https://example.org/releases/{tag}"),
            assets: assets
                .iter()
                .map(|(name, url)| Asset {
                    name: (*name).to_owned(),
                    browser_download_url: (*url).to_owned(),
                    digest: Some("sha256:abcd".to_owned()),
                })
                .collect(),
        }
    }

    #[test]
    fn versions_compare_by_number() {
        assert!(numbers("0.10.0") > numbers("0.9.9"));
        assert!(numbers("1.0") < numbers("1.0.1"));
        assert_eq!(numbers("1.2.3-beta+5"), Some(vec![1, 2, 3]));
        assert_eq!(numbers("latest"), None);
    }

    #[test]
    fn only_a_newer_release_is_an_update() {
        let https = |link: &str| link.starts_with("https://");
        assert_eq!(newer(&release("v0.1.0", &[]), "0.1.0", &https), None);
        assert_eq!(newer(&release("v0.0.9", &[]), "0.1.0", &https), None);
        assert_eq!(newer(&release("nightly", &[]), "0.1.0", &https), None);

        let assets = [
            (
                "SuperTelechargeur-0.2.0-linux-x64.tar.gz",
                "https://x.org/l",
            ),
            ("SuperTelechargeur-0.2.0-windows-x64.zip", "https://x.org/z"),
            (
                "SuperTelechargeur-0.2.0-windows-x64-setup.exe",
                "http://x.org/plain",
            ),
            (
                "SuperTelechargeur-0.2.0-windows-x64-setup.exe",
                "https://x.org/s",
            ),
        ];
        let update = newer(&release("v0.2.0", &assets), "0.1.0", &https).unwrap();
        assert_eq!(update.version, "0.2.0");
        assert_eq!(update.page, "https://example.org/releases/v0.2.0");
        if cfg!(all(windows, target_arch = "x86_64")) {
            let installer = update.installer.unwrap();
            assert_eq!(installer.url, "https://x.org/s");
            assert_eq!(installer.sha256.as_deref(), Some("abcd"));
        } else {
            assert_eq!(update.installer, None);
        }
    }
}
