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

load();
