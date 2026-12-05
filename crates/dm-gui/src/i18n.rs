//! Interface languages. Adding one means a new `Language` variant and a new
//! `Text` table; the compiler then points at everything left to translate.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    English,
    French,
}

impl Language {
    pub const ALL: [Language; 2] = [Language::English, Language::French];

    /// The code saved in the settings.
    pub fn code(self) -> &'static str {
        match self {
            Language::English => "en",
            Language::French => "fr",
        }
    }

    /// Accepts a saved code or a system locale such as `fr-FR` or `fr_CA.UTF-8`.
    pub fn from_code(code: &str) -> Option<Self> {
        let primary = code.split(['-', '_', '.']).next()?.to_ascii_lowercase();
        Self::ALL
            .into_iter()
            .find(|language| language.code() == primary)
    }

    /// The saved choice if there is one, else the system language, else English.
    pub fn resolve(saved: &str) -> Self {
        Self::from_code(saved)
            .or_else(|| sys_locale::get_locale().and_then(|locale| Self::from_code(&locale)))
            .unwrap_or(Language::English)
    }

    pub fn text(self) -> &'static Text {
        match self {
            Language::English => &ENGLISH,
            Language::French => &FRENCH,
        }
    }
}

/// Shown in the language picker: each language in its own words.
impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Language::English => "English",
            Language::French => "Français",
        })
    }
}

/// Every piece of interface text.
pub struct Text {
    pub link_placeholder: &'static str,
    pub sha256_placeholder: &'static str,
    pub download: &'static str,
    pub save_to: &'static str,
    pub change: &'static str,
    pub choose_folder: &'static str,
    pub at_once: &'static str,
    pub connections: &'static str,
    pub speed_limit: &'static str,
    pub no_limit: &'static str,
    pub language: &'static str,
    pub empty: &'static str,

    pub waiting: &'static str,
    pub downloading: &'static str,
    pub paused: &'static str,
    pub failed: &'static str,
    pub done: &'static str,

    pub pause: &'static str,
    pub resume: &'static str,
    pub retry: &'static str,
    pub show_folder: &'static str,
    pub remove: &'static str,

    pub bad_link: &'static str,
    pub bad_sha256: &'static str,
    pub cannot_add: &'static str,
    pub cannot_open_folder: &'static str,

    /// "12 MB of 100 MB"
    pub of: &'static str,
    /// "26 s left"
    pub left: &'static str,
    /// Bytes, then each power of 1024.
    pub units: [&'static str; 5],
}

static ENGLISH: Text = Text {
    link_placeholder: "Paste a link to download",
    sha256_placeholder: "SHA-256 (optional)",
    download: "Download",
    save_to: "Save to",
    change: "Change",
    choose_folder: "Save downloads to",
    at_once: "Downloads at once",
    connections: "Connections per download",
    speed_limit: "Speed limit (KB/s)",
    no_limit: "none",
    language: "Language",
    empty: "No downloads yet. Paste a link above to start.",

    waiting: "Waiting",
    downloading: "Downloading",
    paused: "Paused",
    failed: "Failed",
    done: "Done",

    pause: "Pause",
    resume: "Resume",
    retry: "Retry",
    show_folder: "Show folder",
    remove: "Remove",

    bad_link: "Enter a link starting with http:// or https://",
    bad_sha256: "A SHA-256 checksum is 64 hexadecimal characters",
    cannot_add: "Cannot add the download",
    cannot_open_folder: "Cannot open the folder",

    of: "of",
    left: "left",
    units: ["B", "KB", "MB", "GB", "TB"],
};

static FRENCH: Text = Text {
    link_placeholder: "Collez un lien à télécharger",
    sha256_placeholder: "SHA-256 (facultatif)",
    download: "Télécharger",
    save_to: "Enregistrer dans",
    change: "Modifier",
    choose_folder: "Enregistrer les téléchargements dans",
    at_once: "Téléchargements simultanés",
    connections: "Connexions par téléchargement",
    speed_limit: "Limite de débit (Ko/s)",
    no_limit: "aucune",
    language: "Langue",
    empty: "Aucun téléchargement. Collez un lien ci-dessus pour commencer.",

    waiting: "En attente",
    downloading: "En cours",
    paused: "En pause",
    failed: "Échec",
    done: "Terminé",

    pause: "Pause",
    resume: "Reprendre",
    retry: "Réessayer",
    show_folder: "Ouvrir le dossier",
    remove: "Retirer",

    bad_link: "Saisissez un lien commençant par http:// ou https://",
    bad_sha256: "Une somme SHA-256 comporte 64 caractères hexadécimaux",
    cannot_add: "Impossible d'ajouter le téléchargement",
    cannot_open_folder: "Impossible d'ouvrir le dossier",

    of: "sur",
    left: "restantes",
    units: ["o", "Ko", "Mo", "Go", "To"],
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_and_locales_resolve() {
        assert_eq!(Language::from_code("fr"), Some(Language::French));
        assert_eq!(Language::from_code("fr-FR"), Some(Language::French));
        assert_eq!(Language::from_code("fr_CA.UTF-8"), Some(Language::French));
        assert_eq!(Language::from_code("EN-us"), Some(Language::English));
        assert_eq!(Language::from_code("de-DE"), None);
        assert_eq!(Language::from_code(""), None);
        assert_eq!(Language::resolve("fr"), Language::French);
        for language in Language::ALL {
            assert_eq!(Language::from_code(language.code()), Some(language));
        }
    }
}
