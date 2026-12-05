const api = globalThis.browser ?? globalThis.chrome;
const HOST = "com.supertelechargeur.host";
const DEFAULTS = { capture: true, minSizeMb: 1, lastError: "" };

const capture = document.getElementById("capture");
const minSizeMb = document.getElementById("minSizeMb");
const status = document.getElementById("status");
const error = document.getElementById("error");

// The browser picks the language; texts live in _locales/.
const t = (key, ...values) => api.i18n.getMessage(key, values);
document.documentElement.lang = api.i18n.getUILanguage();
for (const element of document.querySelectorAll("[data-i18n]")) {
  element.textContent = t(element.dataset.i18n);
}

async function load() {
  const saved = { ...DEFAULTS, ...(await api.storage.local.get(DEFAULTS)) };
  capture.checked = saved.capture;
  minSizeMb.value = saved.minSizeMb;
  error.textContent = saved.lastError ? t("lastFailed", saved.lastError) : "";
  // Opening the popup acknowledges the failure.
  await api.action.setBadgeText({ text: "" });

  try {
    const reply = await api.runtime.sendNativeMessage(HOST, { type: "ping" });
    status.textContent = reply?.ok
      ? t("connected", reply.name, reply.version)
      : t("appError");
  } catch {
    status.textContent = t("unreachable");
  }
}

capture.addEventListener("change", () => api.storage.local.set({ capture: capture.checked }));
minSizeMb.addEventListener("change", () => {
  const value = Math.max(0, Number(minSizeMb.value) || 0);
  api.storage.local.set({ minSizeMb: value });
});

function formatSize(bytes) {
  if (!bytes) return "";
  const mb = bytes / (1024 * 1024);
  return mb >= 1024 ? ` · ${(mb / 1024).toFixed(1)} GB` : ` · ${mb.toFixed(0)} MB`;
}

/** Lists the videos the background script saw in the current tab. */
async function loadMedia() {
  const [tab] = await api.tabs.query({ active: true, currentWindow: true });
  if (!tab) return;
  const key = `media:${tab.id}`;
  const list = (await api.storage.session.get(key))[key] ?? [];
  if (list.length === 0) return;

  const container = document.getElementById("media");
  container.classList.remove("hint");
  container.textContent = "";
  for (const entry of list) {
    const name = decodeURIComponent(new URL(entry.url).pathname.split("/").pop() || entry.url);
    const label = document.createElement("span");
    label.textContent = `${entry.kind} · ${name}${formatSize(entry.size)}`;
    label.title = entry.url;
    const button = document.createElement("button");
    button.textContent = t("mediaDownload");
    button.addEventListener("click", async () => {
      button.disabled = true;
      // A playlist is usually called "index" or "master": the page title is a better name.
      const fileName = entry.kind === "HLS" ? tab.title : undefined;
      const reply = await api.runtime.sendMessage({
        type: "download",
        url: entry.url,
        referrer: tab.url,
        fileName,
      });
      if (reply?.ok) {
        button.textContent = t("mediaSent");
      } else {
        button.disabled = false;
        error.textContent = t("lastFailed", reply?.error ?? "");
      }
    });
    const row = document.createElement("div");
    row.className = "media";
    row.append(label, button);
    container.append(row);
  }
}

// ----- Every file linked on the page ----------------------------------------

/** Keeps the links that point at a file rather than at another page. */
function fileLinks(urls) {
  const pages = /^(html?|xhtml|php\d?|aspx?|jsp|cgi|do|action)$/i;
  const found = new Map();
  for (const raw of urls) {
    let url;
    try {
      url = new URL(raw);
    } catch {
      continue;
    }
    if (!/^(https?|ftp):$/.test(url.protocol)) continue;
    url.hash = "";
    let name = url.pathname.split("/").pop();
    try {
      name = decodeURIComponent(name);
    } catch {
      // Keep the raw name.
    }
    const extension = /\.([a-z0-9]{1,5})$/i.exec(name)?.[1];
    if (!extension || pages.test(extension)) continue;
    if (!found.has(url.href)) found.set(url.href, { url: url.href, name });
  }
  return [...found.values()];
}

async function showLinks() {
  const [tab] = await api.tabs.query({ active: true, currentWindow: true });
  let urls;
  try {
    const results = await api.scripting.executeScript({
      target: { tabId: tab.id },
      func: () => Array.from(document.links, (link) => link.href),
    });
    urls = results[0].result ?? [];
  } catch {
    // Browser pages and extension galleries are off limits.
    error.textContent = t("linksBlocked");
    return;
  }
  const links = fileLinks(urls);
  if (links.length === 0) {
    error.textContent = t("linksNone");
    return;
  }
  error.textContent = "";
  document.body.style.width = "380px";
  document.getElementById("showLinks").hidden = true;
  document.getElementById("links").style.display = "block";

  const list = document.getElementById("linkList");
  const all = document.getElementById("linksAll");
  const filter = document.getElementById("linkFilter");
  const send = document.getElementById("downloadLinks");
  filter.placeholder = t("linksFilter");
  const rows = links.map((link) => {
    const box = document.createElement("input");
    box.type = "checkbox";
    box.checked = true;
    const name = document.createElement("span");
    name.textContent = link.name;
    const row = document.createElement("label");
    row.title = link.url;
    row.append(box, name);
    list.append(row);
    return { link, box, row };
  });
  const chosen = () => rows.filter((r) => !r.row.hidden && r.box.checked);
  const refresh = () => {
    send.textContent = t("linksDownload", String(chosen().length));
    send.disabled = chosen().length === 0;
  };
  list.addEventListener("change", refresh);
  all.addEventListener("change", () => {
    for (const r of rows) r.box.checked = all.checked;
    refresh();
  });
  filter.addEventListener("input", () => {
    const wanted = filter.value.trim().toLowerCase();
    for (const r of rows) r.row.hidden = !r.link.name.toLowerCase().includes(wanted);
    refresh();
  });
  send.addEventListener("click", async () => {
    send.disabled = true;
    let sent = 0;
    for (const { link, box } of chosen()) {
      const reply = await api.runtime.sendMessage({
        type: "download",
        url: link.url,
        referrer: tab.url,
      });
      if (!reply?.ok) {
        error.textContent = t("lastFailed", reply?.error ?? "");
        break;
      }
      box.checked = false;
      sent++;
    }
    refresh();
    status.textContent = t("linksSent", String(sent));
  });
  refresh();
}

if (typeof document !== "undefined") {
  document.getElementById("showLinks").addEventListener("click", showLinks);
  load();
  loadMedia();
}

// ----- Access to websites ---------------------------------------------------
// Firefox leaves it to the user; Chrome grants it when the extension is
// installed. Without it no video is noticed and no cookie can be passed on.

const ALL_SITES = { origins: ["<all_urls>"] };
const access = document.getElementById("access");
api.permissions.contains(ALL_SITES).then((granted) => {
  access.style.display = granted ? "none" : "block";
});
document.getElementById("grant").addEventListener("click", async () => {
  // Must be asked straight from the click.
  if (await api.permissions.request(ALL_SITES)) access.style.display = "none";
});
