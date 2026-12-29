# Privacy

SuperTéléchargeur (the app, its bridge and its browser extension) has no
server, no account, no advertising and no usage statistics.

## The browser extension

When a download is handed over, the extension gives the app on the same
computer: the address of the file, the address of the page it came from, the
browser's user-agent string, and the cookies of the site the file is on. The
app sends them to that site, as the browser would have, so that files behind
a login can be fetched. They are stored with the download in the app's queue
on your computer and deleted with it.

The extension observes the responses of the pages you visit to notice videos.
The addresses of those videos stay in the browser, per tab, and are forgotten
when the tab closes or moves to another page.

Nothing is sent anywhere else.

## The app

- It connects to the servers you download from, and for BitTorrent to the
  trackers and peers of the torrent, which see your IP address.
- When the server of a file announces mirrors, the app also downloads from
  those, which see your IP address (this can be turned off in the options).
  Mirrors never receive the cookies or passwords meant for the original site.
- "Look for it on the web", in the properties of a download, sends the name of
  the file to the search engine set in the options (DuckDuckGo by default),
  then opens the pages it finds. This only happens when you press the button.
- When "Look for updates when the app starts" is on (it is by default, and
  can be turned off in the Updates window), it asks GitHub for the latest
  published version. GitHub sees your IP address and the app's version.
- The address of a YouTube video is given to the yt-dlp program on your
  computer, which connects to YouTube. No account or cookie is used.
- Installing ffmpeg or yt-dlp on request goes through the system's package manager.

## Contact

Questions and reports: the issue tracker of the project on GitHub.
