const api = globalThis.browser ?? globalThis.chrome;
const HOST = "com.superidm.host";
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

load();
loadMedia();
