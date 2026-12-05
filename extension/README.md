# SuperTéléchargeur browser extension

Sends downloads from Chrome, Edge, Brave, Chromium or Firefox (121+) to the
SuperTéléchargeur app: automatically, or with **Download with SuperTéléchargeur** in the
right-click menu of a link.

## Setup

1. Build the app and its bridge, which must stay side by side:

   ```
   cargo build --release -p dm-gui -p dm-host
   ```

2. Tell the browsers where the bridge is (per user, no admin rights):

   ```
   target/release/supertelechargeur-host install
   ```

   `--dry-run` shows what it would write. Run it again if you move the
   programs; `supertelechargeur-host uninstall` undoes it.

3. Load the extension from this folder:
   - **Chrome / Edge / Brave**: `chrome://extensions` → enable *Developer
     mode* → *Load unpacked* → choose this folder.
   - **Firefox**: `about:debugging#/runtime/this-firefox` → *Load Temporary
     Add-on* → choose `manifest.json`. To send cookies for sites behind a
     login, allow *Access your data for all websites* in the extension's
     permissions.

4. Restart the browser, then open the extension's popup: it should say
   *Connected to SuperTéléchargeur*.

## How it works

The extension passes the link, the page it came from and the site's cookies to
`supertelechargeur-host`, which the browser starts on demand. The bridge adds the
download to the app's queue and starts the app if it is not running. The
browser's own download is only cancelled once the app has accepted it.

The menu and the popup follow the browser's language (English and French;
add a folder under `_locales/` for another one).

Downloads that need a form submission (POST) cannot be taken over.

## Videos

Players load their video in the background, so there is no link to click.
Start the video, then open the extension's popup: the streams seen in the tab
(HLS playlists and plain video files) are listed with a **Download** button.
Streams protected by DRM, live broadcasts, and streams whose sound and picture
are separate cannot be saved.

Videos whose sound and picture are separate, and DASH videos, are joined by
[ffmpeg](https://ffmpeg.org); the app offers to install it the first time one
is needed.

## Every file of a page

**Files linked on this page…** in the popup lists the links that point at a
file. Filter them by name, untick what you do not want, and send the rest to
the app in one go.
