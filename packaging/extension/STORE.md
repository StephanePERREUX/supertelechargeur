# Publishing the extension

`python packaging/extension/build.py` writes two archives in `target/extension/`:
`supertelechargeur-<version>-chrome.zip` and `-firefox.zip`. Both have been
loaded in a real browser (Chrome 158, Firefox) before this was written; neither
has been submitted to a store yet.

## Chrome Web Store (also serves Edge, Brave and other Chromium browsers)

1. Register at <https://chrome.google.com/webstore/devconsole> (one-time fee).
2. *New item* → upload the `-chrome.zip`.
3. Fill the listing with the texts below, add at least one 1280×800
   screenshot of the popup over a page, and the 128 px icon (`assets/icon.png`).
4. **The published extension gets a new id.** Copy it from the console and
   make the bridge accept it, otherwise the popup says the app is not
   connected:
   - for yourself: `supertelechargeur-host install --chrome-id <id>`;
   - for everyone: add the id next to `CHROME_DEV_ID` in
     `crates/dm-host/src/install.rs` and release a new version of the app.

Microsoft Edge has its own store (<https://partner.microsoft.com/dashboard/microsoftedge>);
the same archive is accepted, and gets yet another id to register the same way.

## Firefox (addons.mozilla.org)

1. Sign in at <https://addons.mozilla.org/developers/> → *Submit a New Add-on*
   → *On this site* → upload the `-firefox.zip`.
2. The id stays `supertelechargeur@supertelechargeur.local`, which the bridge
   already accepts.
3. Reviewers may ask for the source: it is this repository, and the archive
   is `extension/` with a rewritten `manifest.json` (see `build.py`).

To decide before submitting: the Firefox manifest declares
`data_collection_permissions: none`, on the grounds that nothing leaves the
computer. Mozilla's categories speak of data transmitted outside the
extension; if a reviewer counts the hand-over to the local app, declare
`browsingActivity` and `authenticationInfo` instead (one line in `build.py`).

## Listing

**Name**: SuperTéléchargeur

**Summary (en)**: Sends downloads and the videos playing in a page to the
SuperTéléchargeur download manager.

**Summary (fr)** : Envoie les téléchargements et les vidéos des pages au
gestionnaire de téléchargements SuperTéléchargeur.

**Description (en)**

SuperTéléchargeur is a free, open-source download manager for Windows, macOS
and Linux. This extension connects your browser to it:

- downloads started in the browser are handed to the app, which fetches them
  over several connections and can resume them;
- "Download with SuperTéléchargeur" in the right-click menu of a link, a
  video or a sound;
- videos playing in the page (files and HLS streams) are listed in the popup;
- "Files linked on this page" lists every file a page links to, with a
  filter, to download a selection in one go.

The app must be installed: the extension does nothing by itself.

**Description (fr)**

SuperTéléchargeur est un gestionnaire de téléchargements libre et gratuit
pour Windows, macOS et Linux. Cette extension y relie votre navigateur :

- les téléchargements lancés dans le navigateur sont confiés à l'application,
  qui les récupère sur plusieurs connexions et sait les reprendre ;
- « Télécharger avec SuperTéléchargeur » dans le menu du clic droit sur un
  lien, une vidéo ou un son ;
- les vidéos lues dans la page (fichiers et flux HLS) sont listées dans la
  fenêtre de l'extension ;
- « Fichiers liés sur cette page » liste les fichiers vers lesquels la page
  pointe, avec un filtre, pour en télécharger une sélection d'un coup.

L'application doit être installée : l'extension seule ne fait rien.

**Category**: Productivity / Download management.

## Why each permission (the stores ask)

| Permission | Use |
| --- | --- |
| `nativeMessaging` | Talk to the app's bridge on this computer. The only place data goes. |
| `downloads` | Notice a download starting, and cancel the browser's copy once the app has taken it. |
| `contextMenus` | The "Download with SuperTéléchargeur" entry. |
| `cookies` | Pass the site's cookies along with a link, so files behind a login download in the app as they would in the browser. |
| `webRequest` + all sites | Notice responses that are videos, in any page. Requests are only observed, never changed. |
| `scripting`, `activeTab` | Read the links of the current page when "Files linked on this page" is clicked. |
| `storage` | Remember the two settings and the videos seen in each tab. |

**Single purpose**: hand downloads over to the SuperTéléchargeur app.

**Privacy policy**: `docs/PRIVACY.md` in the repository (the stores need its URL).
