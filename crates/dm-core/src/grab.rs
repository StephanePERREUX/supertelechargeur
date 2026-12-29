//! Site grabber: walks the pages of a site from a starting address and lists
//! the files they link to, for the caller to queue. Pages are followed on the
//! starting site only, down to a chosen depth; `robots.txt` is honoured and
//! pages are fetched one at a time.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};

use percent_encoding::percent_decode_str;
use reqwest::{Client, Url};
use tokio_util::sync::CancellationToken;

use crate::engine::{Error, Result};

/// Pages larger than this are not searched for links.
const MAX_PAGE_BYTES: usize = 2 * 1024 * 1024;
/// Extensions of addresses that lead to another page rather than to a file.
const PAGE_EXTENSIONS: [&str; 12] = [
    "html", "htm", "xhtml", "shtml", "php", "php5", "asp", "aspx", "jsp", "cgi", "do", "action",
];

#[derive(Debug, Clone)]
pub struct GrabOptions {
    /// The page to start from.
    pub url: String,
    /// How many links away from the starting page to go; 0 reads only it.
    pub depth: u32,
    /// Lower-case extensions to keep (`pdf`, `zip`); empty keeps every file.
    pub extensions: Vec<String>,
    /// Stop after reading this many pages.
    pub max_pages: usize,
}

impl GrabOptions {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            depth: 1,
            extensions: Vec::new(),
            max_pages: 200,
        }
    }

    /// Reads a filter as people type it: `pdf, .ZIP *.mp3`.
    pub fn parse_extensions(text: &str) -> Vec<String> {
        text.split([',', ';', ' '])
            .map(|word| word.trim().trim_start_matches('*').trim_start_matches('.'))
            .filter(|word| !word.is_empty())
            .map(str::to_ascii_lowercase)
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrabbedFile {
    pub url: String,
    pub name: String,
}

/// How far an exploration has got, readable while it runs.
#[derive(Debug, Default)]
pub struct GrabProgress {
    pages: AtomicUsize,
    files: AtomicUsize,
}

impl GrabProgress {
    pub fn pages(&self) -> usize {
        self.pages.load(Ordering::Relaxed)
    }

    pub fn files(&self) -> usize {
        self.files.load(Ordering::Relaxed)
    }
}

fn failed(reason: impl Into<String>) -> Error {
    Error::Grab(reason.into())
}

/// The lower-case extension of the last part of an address, if it has one.
fn extension(url: &Url) -> Option<String> {
    let last = url.path().rsplit('/').next()?;
    let (stem, extension) = last.rsplit_once('.')?;
    let plausible = !stem.is_empty()
        && (1..=8).contains(&extension.len())
        && extension.chars().all(|c| c.is_ascii_alphanumeric());
    plausible.then(|| extension.to_ascii_lowercase())
}

fn is_page(url: &Url) -> bool {
    extension(url).is_none_or(|e| PAGE_EXTENSIONS.contains(&e.as_str()))
}

fn file_name(url: &Url) -> String {
    let last = url.path().rsplit('/').next().unwrap_or_default();
    percent_decode_str(last).decode_utf8_lossy().into_owned()
}

/// The addresses a page links to (`href` and `src` attributes), resolved
/// against the page's own address. Tolerant of sloppy HTML by design: this
/// looks for attributes, it does not parse the document.
pub(crate) fn links(html: &str, base: &Url) -> Vec<Url> {
    let lower = html.to_ascii_lowercase();
    let mut found = Vec::new();
    for attribute in ["href", "src"] {
        let mut from = 0;
        while let Some(position) = lower[from..].find(attribute) {
            let start = from + position;
            from = start + attribute.len();
            // An attribute, not the end of another word.
            let boundary = lower[..start]
                .chars()
                .next_back()
                .is_none_or(|c| c.is_whitespace() || c == '"' || c == '\'');
            let rest = html[from..].trim_start();
            let Some(rest) = rest.strip_prefix('=').filter(|_| boundary) else {
                continue;
            };
            let rest = rest.trim_start();
            let value = match rest.chars().next() {
                Some(quote @ ('"' | '\'')) => rest[1..].split(quote).next(),
                Some(_) => rest.split(|c: char| c.is_whitespace() || c == '>').next(),
                None => None,
            };
            let value = value.unwrap_or_default().trim().replace("&amp;", "&");
            if value.is_empty() || value.starts_with('#') {
                continue;
            }
            if let Ok(mut url) = base.join(&value) {
                url.set_fragment(None);
                found.push(url);
            }
        }
    }
    found
}

/// The path prefixes `robots.txt` closes to every robot.
fn disallowed(robots: &str) -> Vec<String> {
    let mut rules = Vec::new();
    let mut applies = false;
    let mut in_agents = false;
    for line in robots.lines() {
        let line = line.split('#').next().unwrap_or_default().trim();
        let Some((field, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        match field.trim().to_ascii_lowercase().as_str() {
            "user-agent" => {
                // Consecutive agent lines share the rules that follow.
                applies = (in_agents && applies) || value == "*";
                in_agents = true;
            }
            "disallow" => {
                in_agents = false;
                if applies && !value.is_empty() {
                    rules.push(value.trim_end_matches('*').to_owned());
                }
            }
            _ => in_agents = false,
        }
    }
    rules
}

/// Fetches a page; `None` when the address turns out to be a file.
pub(crate) async fn page(client: &Client, url: &Url) -> Result<Option<String>> {
    let mut response = client.get(url.clone()).send().await?.error_for_status()?;
    let is_html = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().contains("html"));
    if !is_html {
        return Ok(None);
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() >= MAX_PAGE_BYTES {
            break;
        }
    }
    Ok(Some(String::from_utf8_lossy(&body).into_owned()))
}

/// Explores the site and returns the files found, in the order met.
pub async fn grab(
    client: &Client,
    opts: &GrabOptions,
    progress: &GrabProgress,
    cancel: &CancellationToken,
) -> Result<Vec<GrabbedFile>> {
    let mut start = Url::parse(opts.url.trim()).map_err(|e| failed(e.to_string()))?;
    if !matches!(start.scheme(), "http" | "https") {
        return Err(failed("only web pages can be explored"));
    }
    start.set_fragment(None);

    let closed = match start.join("/robots.txt") {
        Ok(robots) => match client.get(robots).send().await {
            Ok(response) if response.status().is_success() => {
                disallowed(&response.text().await.unwrap_or_default())
            }
            _ => Vec::new(),
        },
        Err(_) => Vec::new(),
    };
    let allowed = |url: &Url| !closed.iter().any(|prefix| url.path().starts_with(prefix));

    let wanted = |url: &Url| {
        opts.extensions.is_empty() || extension(url).is_some_and(|e| opts.extensions.contains(&e))
    };
    let mut seen: HashSet<String> = HashSet::from([start.to_string()]);
    let mut pages = VecDeque::from([(start.clone(), 0u32)]);
    let mut files = Vec::new();
    let keep = |url: &Url, files: &mut Vec<GrabbedFile>| {
        if wanted(url) {
            files.push(GrabbedFile {
                url: url.to_string(),
                name: file_name(url),
            });
            progress.files.store(files.len(), Ordering::Relaxed);
        }
    };

    while let Some((url, depth)) = pages.pop_front() {
        if progress.pages() >= opts.max_pages {
            break;
        }
        let fetched = tokio::select! {
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            fetched = page(client, &url) => fetched,
        };
        let html = match fetched {
            Ok(Some(html)) => html,
            // An address without an extension that is a file after all.
            Ok(None) if url != start => {
                keep(&url, &mut files);
                continue;
            }
            Ok(None) => return Err(failed("the address is not a web page")),
            // The starting page has to work; a dead link further on does not.
            Err(error) if url == start => return Err(error),
            Err(_) => continue,
        };
        progress.pages.fetch_add(1, Ordering::Relaxed);

        for link in links(&html, &url) {
            if !matches!(link.scheme(), "http" | "https" | "ftp") || !seen.insert(link.to_string())
            {
                continue;
            }
            if link.scheme() != "ftp" && is_page(&link) {
                let same_site = link.host_str() == start.host_str() && link.port() == start.port();
                if same_site && depth < opts.depth && allowed(&link) {
                    pages.push_back((link, depth + 1));
                }
            } else {
                keep(&link, &mut files);
            }
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_links_in_sloppy_html() {
        let base = Url::parse("https://site.org/docs/index.html").unwrap();
        let html = r##"<a href="a.pdf">A</a> <A HREF='/top/b.zip?x=1&amp;y=2'>B</A>
            <img src=img/logo.png> <a href="#top">top</a> <a href="">none</a>
            <a data-href="ignored.bin">x</a> <a href = "https://cdn.org/c.iso#part">C</a>
            <a href="mailto:me@site.org">mail</a>"##;
        let found: Vec<String> = links(html, &base).iter().map(Url::to_string).collect();
        assert_eq!(
            found,
            [
                "https://site.org/docs/a.pdf",
                "https://site.org/top/b.zip?x=1&y=2",
                "https://cdn.org/c.iso",
                "mailto:me@site.org",
                "https://site.org/docs/img/logo.png",
            ]
        );
    }

    #[test]
    fn tells_pages_from_files() {
        let page = |url| is_page(&Url::parse(url).unwrap());
        assert!(
            page("https://x.org/") && page("https://x.org/about") && page("https://x.org/a.PHP")
        );
        assert!(page("https://x.org/v1.2.3/notes") && page("https://x.org/.hidden"));
        assert!(!page("https://x.org/a.pdf") && !page("https://x.org/a.tar.gz?x=1"));
        assert_eq!(
            file_name(&Url::parse("https://x.org/d/My%20file.zip?t=1").unwrap()),
            "My file.zip"
        );
        assert_eq!(
            GrabOptions::parse_extensions("pdf, .ZIP;*.mp3  "),
            ["pdf", "zip", "mp3"]
        );
    }

    #[test]
    fn reads_robots_rules_for_everyone() {
        let robots = "User-agent: Googlebot\nDisallow: /only-google/\n\n\
            User-agent: other\nUser-agent: *\nDisallow: /private/ # secret\nDisallow:\n\
            Disallow: /tmp*\nAllow: /private/ok\n\nUser-agent: bing\nDisallow: /bing/\n";
        assert_eq!(disallowed(robots), ["/private/", "/tmp"]);
        assert!(disallowed("not a robots file \0").is_empty());
    }
}
