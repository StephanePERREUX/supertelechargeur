// Hands downloads over to the SuperTéléchargeur app through its native-messaging host.
// One file for Chromium browsers (service worker) and Firefox (event page).

const api = globalThis.browser ?? globalThis.chrome;
const HOST = "com.supertelechargeur.host";
const MENU_ID = "supertelechargeur-download";
const DEFAULTS = { capture: true, minSizeMb: 1 };

async function settings() {
  return { ...DEFAULTS, ...(await api.storage.local.get(DEFAULTS)) };
}

/** What the site would have received from the browser: without the cookies
 *  and the referrer, links behind a login answer with an error page. */
async function requestHeaders(url, referrer) {
  const headers = [["User-Agent", navigator.userAgent]];
  if (referrer && /^https?:/i.test(referrer)) headers.push(["Referer", referrer]);
  try {
    const cookies = await api.cookies.getAll({ url });
    if (cookies.length > 0) {
      headers.push(["Cookie", cookies.map((c) => `${c.name}=${c.value}`).join("; ")]);
    }
  } catch {
    // No permission for this site (Firefox asks for it separately): go without.
  }
  return headers;
}

async function sendToApp(url, referrer, fileName) {
  let reply;
  try {
    const headers = await requestHeaders(url, referrer);
    const message = { type: "add", url, headers };
    if (fileName) message.file_name = fileName;
    reply = await api.runtime.sendNativeMessage(HOST, message);
  } catch (error) {
    reply = { ok: false, error: String(error?.message ?? error) };
  }
  reply ??= { ok: false, error: api.i18n.getMessage("noAnswer") };
  // The popup shows the last failure; the badge says there is one.
  await api.storage.local.set({ lastError: reply.ok ? "" : reply.error });
  await api.action.setBadgeText({ text: reply.ok ? "" : "!" });
  return reply;
}

api.runtime.onInstalled.addListener(() => {
  api.contextMenus.create({
    id: MENU_ID,
    title: api.i18n.getMessage("menuDownload"),
    contexts: ["link", "video", "audio"],
  });
});

api.contextMenus.onClicked.addListener((info) => {
  if (info.menuItemId !== MENU_ID) return;
  const url = info.linkUrl ?? info.srcUrl;
  if (url) sendToApp(url, info.pageUrl);
});

api.downloads.onCreated.addListener(async (item) => {
  const { capture, minSizeMb } = await settings();
  const url = item.finalUrl || item.url;
  if (!capture || item.state !== "in_progress" || !/^https?:/i.test(url)) return;
  // The size is often unknown this early; only a known small one is left alone.
  if (item.totalBytes > 0 && item.totalBytes < minSizeMb * 1024 * 1024) return;

  // The browser keeps its own download until the app has accepted this one,
  // so nothing is lost when the app is missing.
  const reply = await sendToApp(url, item.referrer);
  if (!reply.ok) return;
  try {
    await api.downloads.cancel(item.id);
    await api.downloads.erase({ id: item.id });
  } catch {
    // Already finished or removed: the user simply has the file twice.
  }
});

// ----- Videos playing in the page -------------------------------------------
// Players fetch their video in the background, so the address never shows up
// as a link. Responses that look like a video are remembered per tab and
// offered in the popup.

const MEDIA_LIMIT = 30;
const MIN_MEDIA_BYTES = 1024 * 1024;
const mediaKey = (tabId) => `media:${tabId}`;

function describeMedia(details) {
  const header = (name) =>
    details.responseHeaders?.find((h) => h.name.toLowerCase() === name)?.value ?? "";
  const type = header("content-type").toLowerCase();
  const path = new URL(details.url).pathname.toLowerCase();
  if (type.includes("mpegurl") || path.endsWith(".m3u8")) return { kind: "HLS", size: 0 };

  // Whole files only: the pieces of a segmented stream are useless alone.
  const isSegment = type === "video/mp2t" || /\.(ts|m4s)$/.test(path);
  const isVideo = type.startsWith("video/") || /\.(mp4|webm|mkv|mov)$/.test(path);
  if (!isVideo || isSegment) return null;
  const total = Number(header("content-range").split("/")[1]) || Number(header("content-length"));
  if (total > 0 && total < MIN_MEDIA_BYTES) return null;
  return { kind: "video", size: total || 0 };
}

// Storage writes are read-modify-write: one at a time.
let mediaWrites = Promise.resolve();
function updateMedia(tabId, change) {
  mediaWrites = mediaWrites
    .then(async () => {
      const key = mediaKey(tabId);
      const list = (await api.storage.session.get(key))[key] ?? [];
      const next = change(list);
      if (next === list) return;
      if (next.length === 0) await api.storage.session.remove(key);
      else await api.storage.session.set({ [key]: next });
      await api.action.setBadgeText({ tabId, text: next.length ? String(next.length) : "" });
    })
    .catch(() => {});
}

api.webRequest.onResponseStarted.addListener(
  (details) => {
    if (details.tabId < 0 || details.statusCode >= 300) return;
    const media = describeMedia(details);
    if (!media) return;
    updateMedia(details.tabId, (list) =>
      list.some((entry) => entry.url === details.url) || list.length >= MEDIA_LIMIT
        ? list
        : [...list, { url: details.url, ...media }],
    );
  },
  { urls: ["<all_urls>"], types: ["media", "xmlhttprequest", "other"] },
  ["responseHeaders"],
);

// A new page in the tab makes the old videos irrelevant.
api.tabs.onUpdated.addListener((tabId, change) => {
  if (change.url) updateMedia(tabId, (list) => (list.length ? [] : list));
});
api.tabs.onRemoved.addListener((tabId) => api.storage.session.remove(mediaKey(tabId)));

// The popup asks for a detected video to be sent to the app.
api.runtime.onMessage.addListener((message, _sender, respond) => {
  if (message?.type !== "download") return false;
  sendToApp(message.url, message.referrer, message.fileName).then(respond);
  return true;
});
