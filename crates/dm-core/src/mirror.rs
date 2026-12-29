//! The same file elsewhere: mirrors a server announces (`Link` headers,
//! Metalink documents), mirrors somebody typed, and copies found through a
//! web search. Whatever the origin, a mirror is only used once its size and
//! extracts of its content match the file being downloaded.

use std::collections::HashSet;
use std::hash::{BuildHasher, Hasher};
use std::path::Path;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use quick_xml::events::Event;
use reqwest::header::{ACCEPT, ACCEPT_ENCODING, CONTENT_TYPE, HeaderMap, LINK, RANGE};
use reqwest::{Client, RequestBuilder, Response, StatusCode, Url};
use tokio_util::sync::CancellationToken;

use crate::engine::{self, DownloadOptions, Error, Result};
use crate::{filename, grab};

/// Where copies are looked for unless the settings say otherwise.
pub const DEFAULT_SEARCH: &str = "https://html.duckduckgo.com/html/?q={query}";
const METALINK_TYPE: &str = "application/metalink4+xml";
const MAX_METALINK_BYTES: usize = 8 * 1024 * 1024;
const MAX_SEARCH_BYTES: usize = 2 * 1024 * 1024;
/// Extracts compared before a mirror is trusted.
const SAMPLES: usize = 4;
const SAMPLE_BYTES: u64 = 32 * 1024;
/// Pages of results opened to look for the file, and copies then checked.
const MAX_PAGES: usize = 8;
const MAX_CANDIDATES: usize = 12;

fn failed(reason: impl Into<String>) -> Error {
    Error::Mirror(reason.into())
}

pub(crate) fn is_web(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// A request to a server that is not the one the download was asked at: the
/// cookies and passwords meant for that one must not reach it.
pub(crate) fn request(client: &Client, opts: &DownloadOptions, url: &str) -> RequestBuilder {
    let mut request = client.get(url).header(ACCEPT_ENCODING, "identity");
    for (name, value) in &opts.headers {
        if name.eq_ignore_ascii_case("user-agent") {
            request = request.header(name.as_str(), value.as_str());
        }
    }
    request
}

// ---------------------------------------------------------------------------
// What the server announces

/// Mirrors and checksum learnt from the server of the file itself.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Announced {
    /// Best first.
    pub mirrors: Vec<String>,
    /// Addresses of Metalink documents describing the file.
    pub metalinks: Vec<String>,
    /// SHA-256 of the whole file, in hexadecimal.
    pub sha256: Option<String>,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Splits a header at the commas that are neither inside `<...>` nor quoted.
fn header_items(value: &str) -> Vec<&str> {
    let (mut items, mut start) = (Vec::new(), 0);
    let (mut quoted, mut bracketed) = (false, false);
    for (index, letter) in value.char_indices() {
        match letter {
            '"' if !bracketed => quoted = !quoted,
            '<' if !quoted => bracketed = true,
            '>' if !quoted => bracketed = false,
            ',' if !quoted && !bracketed => {
                items.push(&value[start..index]);
                start = index + 1;
            }
            _ => {}
        }
    }
    items.push(&value[start..]);
    items
}

/// Reads the `Link` (RFC 6249) and digest headers of an answer from `base`.
pub(crate) fn announced(headers: &HeaderMap, base: &Url) -> Announced {
    let mut found = Announced::default();
    let mut mirrors: Vec<(u32, String)> = Vec::new();
    let links = headers.get_all(LINK).iter().filter_map(|v| v.to_str().ok());
    for item in links.flat_map(header_items) {
        let Some((target, params)) = item
            .trim()
            .strip_prefix('<')
            .and_then(|rest| rest.split_once('>'))
        else {
            continue;
        };
        let param = |wanted: &str| {
            params.split(';').find_map(|param| {
                let (name, value) = param.split_once('=')?;
                let value = value.trim().trim_matches('"');
                (name.trim().eq_ignore_ascii_case(wanted)).then(|| value.to_ascii_lowercase())
            })
        };
        let Ok(target) = base.join(target.trim()) else {
            continue;
        };
        let target = target.to_string();
        if !is_web(&target) {
            continue;
        }
        match param("rel").as_deref() {
            Some("duplicate") => {
                let priority = param("pri").and_then(|p| p.parse().ok());
                mirrors.push((priority.unwrap_or(999_999), target));
            }
            Some("describedby") if param("type").as_deref() == Some(METALINK_TYPE) => {
                found.metalinks.push(target);
            }
            _ => {}
        }
    }
    mirrors.sort_by_key(|(priority, _)| *priority);
    found.mirrors = mirrors.into_iter().map(|(_, url)| url).collect();
    // `Repr-Digest: sha-256=:base64:` and the older `Digest: SHA-256=base64`.
    found.sha256 = ["repr-digest", "digest"].into_iter().find_map(|name| {
        let value = headers.get(name)?.to_str().ok()?;
        value.split(',').find_map(|item| {
            let (algorithm, digest) = item.trim().split_once('=')?;
            if !algorithm.eq_ignore_ascii_case("sha-256") {
                return None;
            }
            let bytes = BASE64_STANDARD.decode(digest.trim_matches(':')).ok()?;
            (bytes.len() == 32).then(|| hex(&bytes))
        })
    });
    found
}

// ---------------------------------------------------------------------------
// Metalink documents (RFC 5854, and the older version 3)

/// One file a Metalink document describes.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Metalink {
    pub name: String,
    pub size: Option<u64>,
    pub sha256: Option<String>,
    /// Best first; web addresses only.
    pub mirrors: Vec<String>,
}

pub(crate) fn is_metalink(url: &str, content_type: Option<&str>) -> bool {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    let path = path.to_ascii_lowercase();
    path.ends_with(".meta4")
        || path.ends_with(".metalink")
        || content_type.is_some_and(|t| t.to_ascii_lowercase().contains("metalink"))
}

pub(crate) fn parse_metalink(document: &str) -> Result<Vec<Metalink>> {
    let broken = |error: &dyn std::fmt::Display| failed(format!("unreadable Metalink: {error}"));
    let mut reader = quick_xml::Reader::from_str(document);
    let mut files = Vec::new();
    let mut file: Option<(Metalink, Vec<(i64, String)>)> = None;
    // The elements open now, with the hash type or rank of the innermost.
    let mut open: Vec<String> = Vec::new();
    let mut hash_type = String::new();
    let mut rank = 0i64;
    let mut content = String::new();
    loop {
        match reader.read_event().map_err(|e| broken(&e))? {
            Event::Start(tag) => {
                let name = String::from_utf8_lossy(tag.local_name().as_ref()).to_ascii_lowercase();
                let attribute = |wanted: &str| {
                    tag.attributes().flatten().find_map(|a| {
                        (a.key.local_name().as_ref() == wanted.as_bytes()).then(|| {
                            let raw = String::from_utf8_lossy(&a.value).into_owned();
                            match quick_xml::escape::unescape(&raw) {
                                Ok(plain) => plain.into_owned(),
                                Err(_) => raw.clone(),
                            }
                        })
                    })
                };
                content.clear();
                match name.as_str() {
                    "file" => {
                        let described = Metalink {
                            name: attribute("name").unwrap_or_default(),
                            ..Metalink::default()
                        };
                        file = Some((described, Vec::new()));
                    }
                    "hash" => {
                        hash_type = attribute("type").unwrap_or_default().to_ascii_lowercase();
                    }
                    "url" => {
                        let number = |name| attribute(name).and_then(|v| v.parse::<i64>().ok());
                        // Version 4 ranks from 1 up, version 3 from 100 down.
                        rank = number("priority")
                            .or_else(|| number("preference").map(|p| 1000 - p))
                            .unwrap_or(999_999);
                    }
                    _ => {}
                }
                open.push(name);
            }
            Event::Text(text) => {
                content.push_str(&String::from_utf8_lossy(&text));
            }
            Event::GeneralRef(entity) => {
                let name = String::from_utf8_lossy(&entity).into_owned();
                let escaped = format!("&{name};");
                if let Ok(plain) = quick_xml::escape::unescape(&escaped) {
                    content.push_str(&plain);
                }
            }
            Event::CData(text) => content.push_str(&String::from_utf8_lossy(&text)),
            Event::End(_) => {
                let name = open.pop().unwrap_or_default();
                let parent = open.last().map(String::as_str).unwrap_or_default();
                let value = content.trim().to_owned();
                content.clear();
                if name == "file" {
                    if let Some((mut described, mut mirrors)) = file.take() {
                        mirrors.sort_by_key(|(rank, _)| *rank);
                        described.mirrors = mirrors.into_iter().map(|(_, url)| url).collect();
                        files.push(described);
                    }
                    continue;
                }
                let Some((described, mirrors)) = &mut file else {
                    continue;
                };
                match name.as_str() {
                    "size" => described.size = value.parse().ok(),
                    // The hashes of pieces are not that of the file.
                    "hash" if parent != "pieces" && matches!(&*hash_type, "sha-256" | "sha256") => {
                        let plausible =
                            value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit());
                        described.sha256 = plausible.then(|| value.to_ascii_lowercase());
                    }
                    "url" if matches!(parent, "file" | "resources") && is_web(&value) => {
                        mirrors.push((rank, value));
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if files.is_empty() {
        return Err(failed("this Metalink describes no file"));
    }
    Ok(files)
}

/// Reads at most `limit` bytes of an answer.
async fn body(mut response: Response, limit: usize) -> Result<String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() > limit {
            return Err(failed("the answer is too long"));
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Fetches a Metalink document; `None` when the server answers with
/// something else, which is then not read.
pub(crate) async fn fetch_metalink(request: RequestBuilder) -> Result<Option<Vec<Metalink>>> {
    let accept = format!("{METALINK_TYPE}, application/metalink+xml, */*;q=0.1");
    let response = request
        .header(ACCEPT, accept)
        .send()
        .await?
        .error_for_status()?;
    let content_type = response.headers().get(CONTENT_TYPE);
    let content_type = content_type.and_then(|v| v.to_str().ok());
    if !is_metalink(response.url().as_str(), content_type) {
        return Ok(None);
    }
    parse_metalink(&body(response, MAX_METALINK_BYTES).await?).map(Some)
}

// ---------------------------------------------------------------------------
// Making sure it is the same file

/// Extracts of the file, by position.
pub(crate) type Samples = Vec<(u64, Vec<u8>)>;

/// Where to look: the start, the end, and places nobody can foresee.
fn sample_ranges(total: u64) -> Vec<(u64, u64)> {
    if total <= SAMPLE_BYTES * SAMPLES as u64 {
        return vec![(0, total)];
    }
    let last = total - SAMPLE_BYTES;
    let random = std::collections::hash_map::RandomState::new();
    let mut starts = vec![0, last];
    for index in starts.len()..SAMPLES {
        let mut hasher = random.build_hasher();
        hasher.write_usize(index);
        starts.push(hasher.finish() % last);
    }
    starts.into_iter().map(|at| (at, SAMPLE_BYTES)).collect()
}

async fn extract(request: RequestBuilder, start: u64, len: u64, total: u64) -> Result<Vec<u8>> {
    let range = format!("bytes={start}-{}", start + len - 1);
    let mut response = request.header(RANGE, range).send().await?;
    if response.status() != StatusCode::PARTIAL_CONTENT {
        return Err(Error::Status(response.status()));
    }
    if engine::content_range_total(&response) != Some(total) {
        return Err(Error::RemoteChanged);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        bytes.extend_from_slice(&chunk);
        if bytes.len() as u64 >= len {
            break;
        }
    }
    if bytes.len() as u64 != len {
        return Err(Error::Truncated);
    }
    Ok(bytes)
}

/// Extracts of a file of `total` bytes, from a server known to be right.
pub(crate) async fn reference(request: impl Fn() -> RequestBuilder, total: u64) -> Result<Samples> {
    let mut samples = Samples::new();
    for (start, len) in sample_ranges(total) {
        samples.push((start, extract(request(), start, len, total).await?));
    }
    Ok(samples)
}

/// Extracts of what is already on disk: `written` lists the ranges that are,
/// as start and length.
pub(crate) fn local_samples(part: &Path, written: &[(u64, u64)]) -> std::io::Result<Samples> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(part)?;
    let mut samples = Samples::new();
    let written = written.iter().filter(|(_, len)| *len > 0);
    for &(start, len) in written.take(SAMPLES * 2) {
        let take = len.min(SAMPLE_BYTES);
        // The end of each range is the part written last.
        let at = start + len - take;
        let mut bytes = vec![0; take as usize];
        file.seek(SeekFrom::Start(at))?;
        file.read_exact(&mut bytes)?;
        samples.push((at, bytes));
    }
    Ok(samples)
}

/// Whether what `url` holds matches the samples.
pub(crate) async fn matches(
    client: &Client,
    opts: &DownloadOptions,
    url: &str,
    total: u64,
    samples: &Samples,
) -> Result<bool> {
    for (start, expected) in samples {
        let len = expected.len() as u64;
        match extract(request(client, opts, url), *start, len, total).await {
            Ok(bytes) if bytes == *expected => {}
            // Another size is another file.
            Ok(_) | Err(Error::RemoteChanged) => return Ok(false),
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

// ---------------------------------------------------------------------------
// Looking on the web

/// The address a search result really leads to: some engines wrap it.
fn unwrapped(url: Url) -> Option<Url> {
    if url.path() != "/l/" {
        return Some(url);
    }
    let (_, target) = url.query_pairs().find(|(name, _)| name == "uddg")?;
    Url::parse(&target).ok()
}

/// Whether an address names the file, in its last part or, as on some
/// hosting sites, before a final `/download`.
fn names(url: &Url, name: &str) -> bool {
    let segments = url.path().rsplit('/').filter(|s| !s.is_empty()).take(2);
    segments
        .map(|s| percent_encoding::percent_decode_str(s).decode_utf8_lossy())
        .any(|segment| segment.eq_ignore_ascii_case(name))
}

/// The server behind an address.
fn server(url: &Url) -> (Option<String>, Option<u16>) {
    (
        url.host_str().map(str::to_owned),
        url.port_or_known_default(),
    )
}

async fn results(client: &Client, search: &str, query: &str) -> Result<Vec<Url>> {
    let query = percent_encoding::utf8_percent_encode(query, percent_encoding::NON_ALPHANUMERIC);
    let address = search.replace("{query}", &query.to_string());
    let response = client.get(&address).send().await?;
    // Engines answer 202 or 429 when they want a person to prove themselves.
    if response.status() != StatusCode::OK {
        return Err(failed(format!(
            "the search engine refuses the request ({})",
            response.status()
        )));
    }
    let base = response.url().clone();
    let html = body(response, MAX_SEARCH_BYTES).await?;
    let mut seen = HashSet::new();
    Ok(grab::links(&html, &base)
        .into_iter()
        .filter_map(unwrapped)
        .filter(|url| is_web(url.as_str()) && server(url) != server(&base))
        .filter(|url| seen.insert(url.to_string()))
        .collect())
}

/// Looks on the web for other copies of the file `opts` describes and returns
/// the addresses of those that match it. `search` is the address of a search
/// engine with `{query}` for the words, which are the name of the file: that
/// is what the engine gets to know. `target` is where an earlier attempt was
/// saving the file, to compare with when its own server is gone.
///
/// The comparison covers the size and extracts, not every byte: only a
/// checksum proves that a stranger's copy is untouched.
pub async fn find_copies(
    client: &Client,
    opts: &DownloadOptions,
    target: Option<&Path>,
    search: &str,
    cancel: &CancellationToken,
) -> Result<Vec<String>> {
    tokio::select! {
        _ = cancel.cancelled() => Err(Error::Cancelled),
        found = find(client, opts, target, search) => found,
    }
}

async fn find(
    client: &Client,
    opts: &DownloadOptions,
    target: Option<&Path>,
    search: &str,
) -> Result<Vec<String>> {
    let search = match search.trim() {
        "" => DEFAULT_SEARCH,
        other => other,
    };
    if !is_web(search) || !search.contains("{query}") {
        return Err(failed("the search address must contain {query}"));
    }
    let origin = Url::parse(&opts.url).map_err(|e| failed(e.to_string()))?;
    if !is_web(origin.as_str()) {
        return Err(failed("only web downloads have copies to look for"));
    }

    // What to compare with: the server, or what it has already given.
    let never = CancellationToken::new();
    let probe = engine::probe(client, opts, &never).await;
    let known = match &probe {
        Ok(probe) if probe.ranged => match probe.total {
            Some(total) if total > 0 => {
                // Some servers send each request to another machine, and not
                // all of those allow partial requests.
                let samples = reference(|| opts.get_url(client, &opts.url), total).await;
                samples.ok().map(|samples| (total, samples))
            }
            _ => None,
        },
        _ => target.and_then(|target| engine::partial_samples(target, &opts.url)),
    };
    let Some((total, samples)) = known.filter(|(_, samples)| !samples.is_empty()) else {
        return Err(failed("there is nothing to compare copies with"));
    };
    let name = match probe {
        Ok(probe) => probe.name,
        Err(_) => filename::from_url(&origin).unwrap_or_default(),
    };
    if name.is_empty() {
        return Err(failed("the file has no name to look for"));
    }

    // The exact name first; the bare words when that finds nothing.
    let mut found = results(client, search, &format!("\"{name}\"")).await?;
    if found.is_empty() {
        found = results(client, search, &name).await?;
    }
    let (mut candidates, pages): (Vec<Url>, Vec<Url>) =
        found.into_iter().partition(|url| names(url, &name));
    let mut reading = tokio::task::JoinSet::new();
    for page in pages.into_iter().take(MAX_PAGES) {
        let (client, name) = (client.clone(), name.clone());
        reading.spawn(async move {
            let html = grab::page(&client, &page).await.ok().flatten();
            let links = html.map(|html| grab::links(&html, &page));
            let mut links = links.unwrap_or_default();
            links.retain(|link| names(link, &name));
            links
        });
    }
    while let Some(links) = reading.join_next().await {
        candidates.extend(links.unwrap_or_default());
    }

    // An altered copy is easy to slip into a plain connection.
    let plain_allowed = origin.scheme() == "http" || opts.sha256.is_some();
    let mut servers = HashSet::from([server(&origin)]);
    candidates.retain(|url| {
        is_web(url.as_str())
            && (plain_allowed || url.scheme() == "https")
            && !opts.mirrors.contains(&url.to_string())
            && servers.insert(server(url))
    });
    let samples = std::sync::Arc::new(samples);
    let mut checks = tokio::task::JoinSet::new();
    for url in candidates.into_iter().take(MAX_CANDIDATES) {
        let (client, opts, samples) = (client.clone(), opts.clone(), samples.clone());
        checks.spawn(async move {
            let same = matches(&client, &opts, url.as_str(), total, &samples).await;
            same.unwrap_or(false).then(|| url.to_string())
        });
    }
    let mut copies: Vec<String> = Vec::new();
    while let Some(copy) = checks.join_next().await {
        copies.extend(copy.ok().flatten());
    }
    copies.sort();
    Ok(copies)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    #[test]
    fn reads_mirrors_and_checksums_from_headers() {
        let mut headers = HeaderMap::new();
        for value in [
            "<https://b.org/f,1.iso>; rel=duplicate; pri=2, </near.iso>; rel=\"duplicate\"; pri=1",
            "<https://o.org/f.meta4>; rel=describedby; type=\"application/metalink4+xml\"",
            "<ftp://c.org/f.iso>; rel=duplicate, <https://o.org/style.css>; rel=preload, junk",
        ] {
            headers.append(LINK, HeaderValue::from_static(value));
        }
        let digest = format!("md5=x, SHA-256={}", BASE64_STANDARD.encode([0xabu8; 32]));
        headers.insert("digest", HeaderValue::from_str(&digest).unwrap());
        let found = announced(&headers, &Url::parse("https://o.org/d/f.iso").unwrap());
        assert_eq!(
            found.mirrors,
            ["https://o.org/near.iso", "https://b.org/f,1.iso"]
        );
        assert_eq!(found.metalinks, ["https://o.org/f.meta4"]);
        assert_eq!(found.sha256, Some("ab".repeat(32)));
    }

    #[test]
    fn reads_both_versions_of_metalink() {
        let sum = "C2".repeat(32);
        let four = format!(
            r#"<?xml version="1.0"?><metalink xmlns="urn:ietf:params:xml:ns:metalink">
            <publisher><name>x</name><url>https://home.org</url></publisher>
            <file name="a.iso"><size>42</size><hash type="md5">00</hash>
            <hash type="sha-256">{sum}</hash>
            <pieces length="4" type="sha-256"><hash>{}</hash></pieces>
            <url priority="2">https://two.org/a.iso?x=1&amp;y=2</url>
            <url priority="1" location="fr"> https://one.org/a.iso </url>
            <url priority="3">ftp://three.org/a.iso</url></file></metalink>"#,
            "11".repeat(32)
        );
        let files = parse_metalink(&four).unwrap();
        assert_eq!(
            files,
            [Metalink {
                name: "a.iso".into(),
                size: Some(42),
                sha256: Some(sum.to_lowercase()),
                mirrors: vec![
                    "https://one.org/a.iso".into(),
                    "https://two.org/a.iso?x=1&y=2".into()
                ],
            }]
        );
        let three = r#"<metalink version="3.0"><files><file name="b"><resources>
            <url type="http" preference="10">http://low.org/b</url>
            <url type="http" preference="90">http://high.org/b</url>
            </resources></file></files></metalink>"#;
        let files = parse_metalink(three).unwrap();
        assert_eq!(files[0].mirrors, ["http://high.org/b", "http://low.org/b"]);
        assert!(parse_metalink("<html></html>").is_err());
    }

    #[test]
    fn unwraps_results_and_recognises_the_file() {
        let url = |text: &str| Url::parse(text).unwrap();
        let wrapped = url("https://duckduckgo.com/l/?uddg=https%3A%2F%2Fa.org%2Ff%2520x.zip&rut=1");
        let target = unwrapped(wrapped).unwrap();
        assert_eq!(target.as_str(), "https://a.org/f%20x.zip");
        assert!(names(&target, "F x.zip"));
        assert!(names(&url("https://sf.net/p/x.zip/download"), "x.zip"));
        assert!(!names(&url("https://a.org/x.zip.html"), "x.zip"));
    }

    #[test]
    fn samples_stay_inside_the_file() {
        assert_eq!(sample_ranges(10), [(0, 10)]);
        let total = 50 * 1024 * 1024 + 7;
        let ranges = sample_ranges(total);
        assert_eq!(ranges.len(), SAMPLES);
        assert!(ranges.iter().all(|(start, len)| start + len <= total));
        assert!(ranges.contains(&(total - SAMPLE_BYTES, SAMPLE_BYTES)));
    }
}
