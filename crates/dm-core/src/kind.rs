//! Sorting files by type, from their extension.

use std::path::Path;

/// The broad type of a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Compressed,
    Documents,
    Music,
    Programs,
    Video,
}

impl FileKind {
    pub const ALL: [FileKind; 5] = [
        FileKind::Compressed,
        FileKind::Documents,
        FileKind::Music,
        FileKind::Programs,
        FileKind::Video,
    ];

    pub fn extensions(self) -> &'static [&'static str] {
        match self {
            FileKind::Compressed => &["zip", "rar", "7z", "gz", "bz2", "xz", "tar", "tgz", "zst"],
            FileKind::Documents => &[
                "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", "ods", "txt", "epub",
            ],
            FileKind::Music => &["mp3", "flac", "wav", "aac", "ogg", "opus", "m4a", "wma"],
            FileKind::Programs => &["exe", "msi", "dmg", "pkg", "deb", "rpm", "apk", "appimage"],
            FileKind::Video => &[
                "mp4", "mkv", "avi", "mov", "webm", "flv", "wmv", "m4v", "mpg", "mpeg", "ts",
            ],
        }
    }

    /// The folder files of this type are sorted into.
    pub fn folder(self) -> &'static str {
        match self {
            FileKind::Compressed => "Compressed",
            FileKind::Documents => "Documents",
            FileKind::Music => "Music",
            FileKind::Programs => "Programs",
            FileKind::Video => "Video",
        }
    }

    /// The type of a file, from the extension of its name.
    pub fn of(name: &str) -> Option<Self> {
        let extension = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|kind| kind.extensions().contains(&extension.as_str()))
    }

    /// The type a download will have, as far as its address and the name
    /// asked for can tell. Video streams and YouTube pages count as videos.
    pub fn of_download(url: &str, file_name: Option<&str>) -> Option<Self> {
        let path = url.split(['?', '#']).next().unwrap_or(url);
        let last = path.rsplit('/').next().unwrap_or(path);
        let lower = last.to_ascii_lowercase();
        if lower.ends_with(".m3u8") || lower.ends_with(".mpd") || crate::youtube::is_video_page(url)
        {
            return Some(FileKind::Video);
        }
        file_name.and_then(Self::of).or_else(|| Self::of(last))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_files_by_extension() {
        assert_eq!(FileKind::of("Setup.EXE"), Some(FileKind::Programs));
        assert_eq!(FileKind::of("archive.tar.gz"), Some(FileKind::Compressed));
        assert_eq!(FileKind::of("notes"), None);
        assert_eq!(FileKind::of("photo.jpg"), None);

        let of = FileKind::of_download;
        assert_eq!(of("https://x/a/song.mp3?t=1", None), Some(FileKind::Music));
        assert_eq!(
            of("https://x/play/master.m3u8", None),
            Some(FileKind::Video)
        );
        assert_eq!(of("https://youtu.be/abc", None), Some(FileKind::Video));
        assert_eq!(
            of("https://x/get?id=3", Some("Report.pdf")),
            Some(FileKind::Documents)
        );
        assert_eq!(of("https://x/get?id=3", None), None);
        // The name asked for wins over the address.
        assert_eq!(
            of("https://x/dl.zip", Some("film.mkv")),
            Some(FileKind::Video)
        );
    }
}
