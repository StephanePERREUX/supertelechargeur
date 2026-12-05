// Hands downloads over to the SuperIDM app through its native-messaging host.
// One file for Chromium browsers (service worker) and Firefox (event page).

const api = globalThis.browser ?? globalThis.chrome;
const HOST = "com.superidm.host";
const MENU_ID = "superidm-download";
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

async function sendToApp(url, referrer) {
  let reply;
  try {
    const headers = await requestHeaders(url, referrer);
    reply = await api.runtime.sendNativeMessage(HOST, { type: "add", url, headers });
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
