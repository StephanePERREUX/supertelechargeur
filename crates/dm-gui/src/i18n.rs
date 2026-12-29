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
    // Menu bar
    pub menu_tasks: &'static str,
    pub menu_file: &'static str,
    pub menu_downloads: &'static str,
    pub menu_view: &'static str,
    pub menu_help: &'static str,

    // Commands, shared by the menus and the toolbar
    pub new_download: &'static str,
    pub add_url: &'static str,
    pub exit: &'static str,
    pub resume: &'static str,
    pub stop: &'static str,
    pub delete: &'static str,
    pub open_folder: &'static str,
    pub resume_all: &'static str,
    pub stop_all: &'static str,
    pub delete_completed: &'static str,
    pub delete_completed_short: &'static str,
    pub options: &'static str,
    pub hide_categories: &'static str,
    pub show_categories: &'static str,
    pub sort_added: &'static str,
    pub sort_name: &'static str,
    pub sort_size: &'static str,
    pub sort_status: &'static str,
    pub about: &'static str,

    // Category panel
    pub categories: &'static str,
    pub cat_all: &'static str,
    pub cat_compressed: &'static str,
    pub cat_documents: &'static str,
    pub cat_music: &'static str,
    pub cat_programs: &'static str,
    pub cat_video: &'static str,
    pub cat_unfinished: &'static str,
    pub cat_finished: &'static str,

    // Table
    pub col_name: &'static str,
    pub col_size: &'static str,
    pub col_status: &'static str,
    pub col_time_left: &'static str,
    pub col_rate: &'static str,
    pub empty: &'static str,
    pub waiting: &'static str,
    pub paused: &'static str,
    pub failed: &'static str,
    pub done: &'static str,
    /// "3 downloads" in the status bar.
    pub downloads: &'static str,

    // Dialogs
    pub address: &'static str,
    pub sha256: &'static str,
    pub ok: &'static str,
    pub cancel: &'static str,
    pub close: &'static str,
    pub save_to: &'static str,
    pub change: &'static str,
    pub choose_folder: &'static str,
    pub at_once: &'static str,
    pub connections: &'static str,
    pub speed_limit: &'static str,
    pub no_limit: &'static str,
    pub language: &'static str,
    pub about_text: &'static str,

    // Errors
    pub bad_link: &'static str,
    pub bad_sha256: &'static str,
    pub cannot_add: &'static str,
    pub cannot_open_folder: &'static str,

    // Later additions
    pub user: &'static str,
    pub password: &'static str,
    pub schedule_only: &'static str,
    pub and: &'static str,
    pub schedule_waiting: &'static str,
    pub dark_theme: &'static str,
    pub proxy: &'static str,
    pub sort_by_type: &'static str,
    pub torrent_incoming: &'static str,
    pub seed_after: &'static str,
    pub extract: &'static str,
    pub extract_title: &'static str,
    pub extract_offer: &'static str,
    pub extract_always_offer: &'static str,
    pub extracting: &'static str,
    pub extracted_to: &'static str,
    pub already_listed: &'static str,
    pub show_it: &'static str,
    pub open_file: &'static str,
    pub download_again: &'static str,
    pub torrent_port: &'static str,
    pub automatic: &'static str,
    pub seed_until: &'static str,
    pub sharing: &'static str,
    pub on_complete: &'static str,
    pub customize: &'static str,
    pub customize_title: &'static str,
    pub columns: &'static str,
    pub toolbar: &'static str,
    pub tool_labels: &'static str,
    pub col_url: &'static str,
    pub no_link_in_file: &'static str,
    pub queues: &'static str,
    pub queue_all: &'static str,
    pub queue_main: &'static str,
    pub queues_menu: &'static str,
    pub queue_new: &'static str,
    pub queue_default_name: &'static str,
    pub queue_at_once: &'static str,
    pub queue_hours: &'static str,
    pub queue_name: &'static str,
    pub move_to: &'static str,
    pub queue: &'static str,
    pub choose_content: &'static str,
    pub listing: &'static str,
    pub col_upload: &'static str,
    pub properties: &'static str,
    pub prop_folder: &'static str,
    pub prop_category: &'static str,
    pub prop_saved_as: &'static str,
    pub sources: &'static str,
    pub source_wait: &'static str,
    pub source_failed: &'static str,
    pub source_different: &'static str,
    pub mirror_hint: &'static str,
    pub mirror_add: &'static str,
    pub mirror_use: &'static str,
    pub copies_find: &'static str,
    pub copies_searching: &'static str,
    pub copies_note: &'static str,
    pub copies_none: &'static str,
    pub copies_check: &'static str,
    pub mirrors_auto: &'static str,
    pub search_engine: &'static str,
    pub upload_limit: &'static str,
    pub browsers_menu: &'static str,
    pub update_menu: &'static str,
    pub update_title: &'static str,
    pub update_checking: &'static str,
    pub update_none: &'static str,
    pub update_found: &'static str,
    pub update_install: &'static str,
    pub update_install_note: &'static str,
    pub update_page: &'static str,
    pub update_downloading: &'static str,
    pub update_auto: &'static str,
    pub browsers_title: &'static str,
    pub browsers_text: &'static str,
    pub browsers_connect: &'static str,
    pub browsers_folder: &'static str,
    pub browsers_done: &'static str,
    pub browsers_failed: &'static str,
    pub browsers_missing: &'static str,
    pub grab: &'static str,
    pub grab_start: &'static str,
    pub grab_depth: &'static str,
    pub grab_types: &'static str,
    pub grab_types_hint: &'static str,
    pub grab_explore: &'static str,
    pub grab_pages: &'static str,
    pub grab_files: &'static str,
    pub grab_none: &'static str,
    pub grab_all: &'static str,
    pub grab_download: &'static str,
    pub proxy_hint: &'static str,
    pub tool_title: &'static str,
    pub ffmpeg_needed: &'static str,
    pub ytdlp_needed: &'static str,
    pub tool_manual: &'static str,
    pub tool_failed: &'static str,
    pub install: &'static str,
    pub installing: &'static str,

    /// Bytes, then each power of 1024.
    pub units: [&'static str; 5],
}

static ENGLISH: Text = Text {
    menu_tasks: "Tasks",
    menu_file: "File",
    menu_downloads: "Downloads",
    menu_view: "View",
    menu_help: "Help",

    new_download: "New download…",
    add_url: "Add URL",
    exit: "Exit",
    resume: "Resume",
    stop: "Stop",
    delete: "Delete",
    open_folder: "Open folder",
    resume_all: "Resume all",
    stop_all: "Stop all",
    delete_completed: "Delete all completed",
    delete_completed_short: "Delete done",
    options: "Options",
    hide_categories: "Hide categories",
    show_categories: "Show categories",
    sort_added: "Sort by order added",
    sort_name: "Sort by file name",
    sort_size: "Sort by size",
    sort_status: "Sort by status",
    about: "About",

    categories: "Categories",
    cat_all: "All downloads",
    cat_compressed: "Compressed",
    cat_documents: "Documents",
    cat_music: "Music",
    cat_programs: "Programs",
    cat_video: "Video",
    cat_unfinished: "Unfinished",
    cat_finished: "Finished",

    col_name: "File name",
    col_size: "Size",
    col_status: "Status",
    col_time_left: "Time left",
    col_rate: "Transfer rate",
    empty: "Nothing here. Use “Add URL” to start a download.",
    waiting: "Waiting",
    paused: "Paused",
    failed: "Failed",
    done: "Complete",
    downloads: "downloads",

    address: "Address",
    sha256: "SHA-256 (optional)",
    ok: "OK",
    cancel: "Cancel",
    close: "Close",
    save_to: "Save to",
    change: "Change",
    choose_folder: "Save downloads to",
    at_once: "Downloads at once",
    connections: "Connections per download",
    speed_limit: "Speed limit (KB/s)",
    no_limit: "none",
    language: "Language",
    about_text: "A free, open-source download manager written in Rust.",

    bad_link: "Enter a web, FTP or magnet link (http://, https://, ftp://, magnet:)",
    bad_sha256: "A SHA-256 checksum is 64 hexadecimal characters",
    cannot_add: "Cannot add the download",
    cannot_open_folder: "Cannot open the folder",

    user: "User name (optional)",
    password: "Password",
    schedule_only: "Only download between",
    and: "and",
    schedule_waiting: "Waiting for the scheduled time",
    dark_theme: "Dark theme",
    proxy: "Proxy",
    torrent_incoming: "BitTorrent: accept incoming connections",
    torrent_port: "port",
    automatic: "auto",
    already_listed: "Already in the list",
    show_it: "Show it",
    open_file: "Open the file",
    download_again: "Download again",
    extract: "Extract the archive",
    extract_title: "Archive downloaded",
    extract_offer: "extract it into a folder next to it?",
    extract_always_offer: "Offer to extract archives (ZIP, RAR, 7z) when they finish",
    extracting: "Extracting",
    extracted_to: "Extracted to",
    seed_after: "BitTorrent: keep sharing when done",
    seed_until: "until",
    sharing: "Sharing",
    sort_by_type: "Sort into folders by type (Video, Music…)",
    on_complete: "Command when a download finishes",
    customize: "Customize…",
    customize_title: "Customize the window",
    columns: "Columns",
    toolbar: "Toolbar",
    tool_labels: "Text under the icons",
    col_url: "Address",
    no_link_in_file: "No link found in the dropped file",
    queues: "Queues",
    queue_all: "All queues",
    queue_main: "Main queue",
    queues_menu: "Queues…",
    queue_new: "New queue",
    queue_default_name: "Queue",
    queue_at_once: "At once",
    queue_hours: "Hours",
    queue_name: "Name",
    move_to: "Move to:",
    queue: "Queue",
    choose_content: "Choose the content…",
    listing: "Reading the torrent…",
    col_upload: "Upload",
    properties: "Properties",
    prop_folder: "Folder",
    prop_category: "Category",
    prop_saved_as: "Saved as",
    sources: "Sources",
    source_wait: "to be checked",
    source_failed: "unavailable",
    source_different: "another file",
    mirror_hint: "Another address of the same file",
    mirror_add: "Add",
    mirror_use: "Use",
    copies_find: "Look for it on the web",
    copies_searching: "Searching…",
    copies_note: "Sends the name of the file to",
    copies_none: "No identical copy found.",
    copies_check: "Same size and same extracts. Only a SHA-256 checksum proves that every byte is the same.",
    mirrors_auto: "Use the mirrors servers announce",
    search_engine: "Search engine",
    upload_limit: "BitTorrent upload limit (KB/s)",
    browsers_menu: "Browser integration…",
    update_menu: "Check for updates…",
    update_title: "Updates",
    update_checking: "Looking for a newer version…",
    update_none: "You have the latest version",
    update_found: "has a newer version",
    update_install: "Download and install",
    update_install_note: "The app closes to let the installer work; unfinished downloads resume afterwards.",
    update_page: "Open the download page",
    update_downloading: "Downloading version",
    update_auto: "Look for updates when the app starts",
    browsers_title: "Browser integration",
    browsers_text: "The browser extension hands downloads and detected videos to this app. Connect the browsers first, then load the extension: in Chrome, Edge or Brave open chrome://extensions, turn on Developer mode, choose \"Load unpacked\" and pick the extension folder.",
    browsers_connect: "Connect the browsers",
    browsers_folder: "Open the extension folder",
    browsers_done: "Browsers connected. Restart them to finish.",
    browsers_failed: "The browsers could not be connected",
    browsers_missing: "The bridge program (supertelechargeur-host) was not found next to the app.",
    grab: "Site grabber…",
    grab_start: "Starting page",
    grab_depth: "Depth (links followed)",
    grab_types: "File types",
    grab_types_hint: "all, or: pdf, zip",
    grab_explore: "Explore",
    grab_pages: "pages read",
    grab_files: "files found",
    grab_none: "No file found",
    grab_all: "All",
    grab_download: "Download the selection",
    proxy_hint: "system settings",
    tool_title: "{tool} is needed",
    ffmpeg_needed: "This video comes as separate sound and picture. Joining them takes ffmpeg, a free program that is not installed on this computer.",
    ytdlp_needed: "YouTube videos are fetched by yt-dlp, a free program that is not installed on this computer. Installing it may also install Deno and ffmpeg, which it relies on.",
    tool_manual: "Install the \"{tool}\" package with your system's package manager, then resume the download.",
    tool_failed: "{tool} could not be installed. If this app was started as administrator, close it, start it normally and try again. Otherwise install {tool} yourself, then resume the download.",
    install: "Install {tool}",
    installing: "Installing…",

    units: ["B", "KB", "MB", "GB", "TB"],
};

static FRENCH: Text = Text {
    menu_tasks: "Tâches",
    menu_file: "Fichier",
    menu_downloads: "Téléchargements",
    menu_view: "Affichage",
    menu_help: "Aide",

    new_download: "Nouveau téléchargement…",
    add_url: "Ajout URL",
    exit: "Quitter",
    resume: "Reprendre",
    stop: "Arrêter",
    delete: "Supprimer",
    open_folder: "Ouvrir le dossier",
    resume_all: "Tout reprendre",
    stop_all: "Tout arrêter",
    delete_completed: "Supprimer tous les terminés",
    delete_completed_short: "Suppr. terminés",
    options: "Options",
    hide_categories: "Masquer les catégories",
    show_categories: "Afficher les catégories",
    sort_added: "Classer par ordre d'ajout",
    sort_name: "Classer par nom de fichier",
    sort_size: "Classer par taille",
    sort_status: "Classer par statut",
    about: "À propos",

    categories: "Catégories",
    cat_all: "Tous les téléchargements",
    cat_compressed: "Archives",
    cat_documents: "Documents",
    cat_music: "Musique",
    cat_programs: "Programmes",
    cat_video: "Vidéos",
    cat_unfinished: "Incomplets",
    cat_finished: "Terminés",

    col_name: "Nom du fichier",
    col_size: "Taille",
    col_status: "Statut",
    col_time_left: "Temps restant",
    col_rate: "Débit",
    empty: "Rien ici. Utilisez « Ajout URL » pour lancer un téléchargement.",
    waiting: "En attente",
    paused: "En pause",
    failed: "Échec",
    done: "Terminé",
    downloads: "téléchargements",

    address: "Adresse",
    sha256: "SHA-256 (facultatif)",
    ok: "OK",
    cancel: "Annuler",
    close: "Fermer",
    save_to: "Enregistrer dans",
    change: "Modifier",
    choose_folder: "Enregistrer les téléchargements dans",
    at_once: "Téléchargements simultanés",
    connections: "Connexions par téléchargement",
    speed_limit: "Limite de débit (Ko/s)",
    no_limit: "aucune",
    language: "Langue",
    about_text: "Un gestionnaire de téléchargements libre et open source, écrit en Rust.",

    bad_link: "Saisissez un lien web, FTP ou magnet (http://, https://, ftp://, magnet:)",
    bad_sha256: "Une somme SHA-256 comporte 64 caractères hexadécimaux",
    cannot_add: "Impossible d'ajouter le téléchargement",
    cannot_open_folder: "Impossible d'ouvrir le dossier",

    user: "Identifiant (facultatif)",
    password: "Mot de passe",
    schedule_only: "Télécharger uniquement entre",
    and: "et",
    schedule_waiting: "En attente de l'horaire planifié",
    dark_theme: "Thème sombre",
    proxy: "Proxy",
    torrent_incoming: "BitTorrent : accepter les connexions entrantes",
    torrent_port: "port",
    automatic: "auto",
    already_listed: "Déjà dans la liste",
    show_it: "L'afficher",
    open_file: "Ouvrir le fichier",
    download_again: "Télécharger à nouveau",
    extract: "Extraire l'archive",
    extract_title: "Archive téléchargée",
    extract_offer: "l'extraire dans un dossier à côté ?",
    extract_always_offer: "Proposer d'extraire les archives (ZIP, RAR, 7z) terminées",
    extracting: "Extraction",
    extracted_to: "Extrait dans",
    seed_after: "BitTorrent : partager une fois terminé",
    seed_until: "jusqu'à",
    sharing: "Partage",
    sort_by_type: "Ranger par type dans des sous-dossiers (Video, Music…)",
    on_complete: "Commande en fin de téléchargement",
    customize: "Personnaliser…",
    customize_title: "Personnaliser la fenêtre",
    columns: "Colonnes",
    toolbar: "Barre d'outils",
    tool_labels: "Texte sous les icônes",
    col_url: "Adresse",
    no_link_in_file: "Aucun lien trouvé dans le fichier déposé",
    queues: "Files d'attente",
    queue_all: "Toutes les files",
    queue_main: "File principale",
    queues_menu: "Files d'attente…",
    queue_new: "Nouvelle file",
    queue_default_name: "File",
    queue_at_once: "Simultanés",
    queue_hours: "Plage horaire",
    queue_name: "Nom",
    move_to: "Déplacer vers :",
    queue: "File d'attente",
    choose_content: "Choisir le contenu…",
    listing: "Lecture du torrent…",
    col_upload: "Envoi",
    properties: "Propriétés",
    prop_folder: "Dossier",
    prop_category: "Catégorie",
    prop_saved_as: "Enregistré sous",
    sources: "Sources",
    source_wait: "à vérifier",
    source_failed: "indisponible",
    source_different: "autre fichier",
    mirror_hint: "Autre adresse du même fichier",
    mirror_add: "Ajouter",
    mirror_use: "Utiliser",
    copies_find: "Chercher sur Internet",
    copies_searching: "Recherche…",
    copies_note: "Envoie le nom du fichier à",
    copies_none: "Aucune copie identique trouvée.",
    copies_check: "Même taille et mêmes extraits. Seule une empreinte SHA-256 prouve que tout est identique.",
    mirrors_auto: "Utiliser les miroirs annoncés par les serveurs",
    search_engine: "Moteur de recherche",
    upload_limit: "Limite d'envoi BitTorrent (Ko/s)",
    browsers_menu: "Intégration aux navigateurs…",
    update_menu: "Rechercher des mises à jour…",
    update_title: "Mises à jour",
    update_checking: "Recherche d'une version plus récente…",
    update_none: "Vous avez la dernière version",
    update_found: "a une version plus récente",
    update_install: "Télécharger et installer",
    update_install_note: "L'application se ferme pour laisser faire l'installateur ; les téléchargements inachevés reprennent ensuite.",
    update_page: "Ouvrir la page de téléchargement",
    update_downloading: "Téléchargement de la version",
    update_auto: "Rechercher les mises à jour au démarrage",
    browsers_title: "Intégration aux navigateurs",
    browsers_text: "L'extension de navigateur confie à cette application les téléchargements et les vidéos détectées. Connectez d'abord les navigateurs, puis chargez l'extension : dans Chrome, Edge ou Brave, ouvrez chrome://extensions, activez le mode développeur, choisissez « Charger l'extension non empaquetée » et sélectionnez le dossier de l'extension.",
    browsers_connect: "Connecter les navigateurs",
    browsers_folder: "Ouvrir le dossier de l'extension",
    browsers_done: "Navigateurs connectés. Redémarrez-les pour terminer.",
    browsers_failed: "Impossible de connecter les navigateurs",
    browsers_missing: "Le programme passerelle (supertelechargeur-host) est introuvable à côté de l'application.",
    grab: "Aspirateur de site…",
    grab_start: "Page de départ",
    grab_depth: "Profondeur (liens suivis)",
    grab_types: "Types de fichiers",
    grab_types_hint: "tous, ou : pdf, zip",
    grab_explore: "Explorer",
    grab_pages: "pages lues",
    grab_files: "fichiers trouvés",
    grab_none: "Aucun fichier trouvé",
    grab_all: "Tout",
    grab_download: "Télécharger la sélection",
    proxy_hint: "réglages du système",
    tool_title: "{tool} est nécessaire",
    ffmpeg_needed: "Le son et l'image de cette vidéo sont fournis séparément. Les réunir demande ffmpeg, un logiciel libre qui n'est pas installé sur cet ordinateur.",
    ytdlp_needed: "Les vidéos YouTube sont récupérées par yt-dlp, un logiciel libre qui n'est pas installé sur cet ordinateur. Son installation peut aussi ajouter Deno et ffmpeg, dont il se sert.",
    tool_manual: "Installez le paquet « {tool} » avec le gestionnaire de paquets de votre système, puis reprenez le téléchargement.",
    tool_failed: "{tool} n'a pas pu être installé. Si l'application a été lancée en tant qu'administrateur, fermez-la, relancez-la normalement et réessayez. Sinon, installez {tool} vous-même, puis reprenez le téléchargement.",
    install: "Installer {tool}",
    installing: "Installation…",

    units: ["o", "Ko", "Mo", "Go", "To"],
};

/// How the engine words its errors, and the same in French. The engine
/// reports in English and the queue remembers that text; it is translated
/// when shown. Each entry is the start of a message: what follows it (a
/// status code, a system message) is kept as it is.
const FRENCH_ERRORS: [(&str, &str); 21] = [
    (
        "cannot use another source: there is nothing to compare copies with",
        "Rien à quoi comparer les copies",
    ),
    (
        "cannot use another source: the search engine refuses the request",
        "Le moteur de recherche refuse la demande",
    ),
    (
        "cannot use another source: the search address must contain {query}",
        "L'adresse du moteur de recherche doit contenir {query}",
    ),
    (
        "cannot use another source: ",
        "Impossible d'utiliser une autre source : ",
    ),
    (
        "cannot extract the archive: ",
        "Impossible d'extraire l'archive : ",
    ),
    (
        "cannot check for updates: ",
        "Impossible de rechercher les mises à jour : ",
    ),
    ("HTTP error: ", "Erreur HTTP : "),
    ("I/O error: ", "Erreur d'écriture ou de lecture : "),
    (
        "unexpected HTTP status ",
        "Réponse inattendue du serveur : ",
    ),
    (
        "the remote file changed, or the server stopped honouring range requests",
        "Le fichier distant a changé, ou le serveur ne permet plus la reprise",
    ),
    (
        "the server closed the connection before sending the whole file",
        "Le serveur a coupé la connexion avant la fin du fichier",
    ),
    ("download cancelled", "Téléchargement annulé"),
    ("checksum mismatch: ", "Empreinte SHA-256 différente : "),
    (
        "ffmpeg is needed for this video, and it is not installed",
        "Cette vidéo demande ffmpeg, qui n'est pas installé",
    ),
    (
        "yt-dlp is needed for YouTube videos, and it is not installed",
        "Les vidéos YouTube demandent yt-dlp, qui n'est pas installé",
    ),
    (
        "this site cannot be explored: ",
        "Ce site ne peut pas être exploré : ",
    ),
    ("BitTorrent error: ", "Erreur BitTorrent : "),
    ("FTP error: ", "Erreur FTP : "),
    (
        "this stream cannot be downloaded: ",
        "Ce flux ne peut pas être téléchargé : ",
    ),
    (
        "a download task crashed: ",
        "Une tâche de téléchargement a planté : ",
    ),
    ("database error: ", "Erreur de la base de données : "),
];

impl Language {
    /// An error of the engine, in this language where it is a known one.
    pub fn error(self, message: &str) -> String {
        if self == Language::French {
            for (english, french) in FRENCH_ERRORS {
                if let Some(rest) = message.strip_prefix(english) {
                    return format!("{french}{rest}");
                }
            }
        }
        message.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_errors_are_translated_and_keep_their_details() {
        let status = "unexpected HTTP status 404 Not Found";
        assert_eq!(Language::English.error(status), status);
        assert_eq!(
            Language::French.error(status),
            "Réponse inattendue du serveur : 404 Not Found"
        );
        assert_eq!(Language::French.error("something new"), "something new");
        // Every engine error is covered, under its current wording.
        let cancelled = dm_core::Error::Cancelled.to_string();
        assert_ne!(Language::French.error(&cancelled), cancelled);
        let missing = dm_core::Error::FfmpegMissing.to_string();
        assert_ne!(Language::French.error(&missing), missing);
        let missing = dm_core::Error::YtDlpMissing.to_string();
        assert_ne!(Language::French.error(&missing), missing);
        let truncated = dm_core::Error::Truncated.to_string();
        assert_ne!(Language::French.error(&truncated), truncated);
        let changed = dm_core::Error::RemoteChanged.to_string();
        assert_ne!(Language::French.error(&changed), changed);
        for sample in [
            dm_core::Error::Ftp("x".into()),
            dm_core::Error::Torrent("x".into()),
            dm_core::Error::Stream("x".into()),
            dm_core::Error::Grab("x".into()),
            dm_core::Error::Mirror("x".into()),
        ] {
            let message = sample.to_string();
            let translated = Language::French.error(&message);
            assert_ne!(translated, message);
            assert!(translated.ends_with('x'));
        }
    }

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
