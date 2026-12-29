// Only call translators on UI copy, never on resource names or service data.
export function chooseLanguage(saved, browser) {
  if (saved === "en" || saved === "es") return saved;
  return /^es(-|$)/i.test(browser) ? "es" : "en";
}

function preference(key) {
  try { return globalThis.localStorage?.getItem(key); }
  catch { return null; }
}

export let language = chooseLanguage(preference("azemu.language"), typeof window === "undefined" ? "en" : navigator.language);

export function translator(messages, locale) {
  return text => (locale ?? language) === "es" && Object.hasOwn(messages, text) ? messages[text] : text;
}

export function initPreferences(onLanguageChange) {
  // Capture only the static shell, before any resource data is rendered.
  const labels = [];
  for (const [selector, property, key] of [
    ["[data-es]", "textContent", "es"],
    ["[data-label-es]", "ariaLabel", "labelEs"],
    ["[data-placeholder-es]", "placeholder", "placeholderEs"],
  ]) {
    for (const el of document.querySelectorAll(selector)) {
      const english = el[property];
      labels.push(() => { el[property] = language === "es" ? el.dataset[key] : english; });
    }
  }
  const root = document.documentElement;
  function applyLanguage() {
    root.lang = language;
    for (const update of labels) update();
  }
  applyLanguage();

  const theme = document.querySelector("#theme");
  const locale = document.querySelector("#language");
  const saved = preference("azemu.theme");
  theme.value = ["dark", "light"].includes(saved) ? saved : "system";
  root.dataset.theme = theme.value;
  locale.value = language;

  theme.onchange = () => {
    root.dataset.theme = theme.value;
    try { localStorage.setItem("azemu.theme", theme.value); } catch { /* Session only. */ }
  };
  locale.onchange = () => {
    language = locale.value;
    try { localStorage.setItem("azemu.language", language); } catch { /* Session only. */ }
    applyLanguage();
    onLanguageChange();
  };
}
