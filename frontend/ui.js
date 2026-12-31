import { translator } from "./i18n.js";

const t = translator({
  "Copied": "Copiado",
  "Copy this value": "Copia este valor",
  "Cancel": "Cancelar",
  "The receipt is stale. Another client received or updated this message. Close and refresh.": "El recibo ya no es válido. Otro cliente recibió o actualizó este mensaje. Cierra el panel y actualiza la lista."
});

const $ = selector => document.querySelector(selector);
const dialog = $("dialog");
const content = $("#content");
function el(tag, text, cls) {
  const node = document.createElement(tag);
  if (text != null) node.textContent = text;
  if (cls) node.className = cls;
  return node;
}
function icon(id) {
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  const use = document.createElementNS(svg.namespaceURI, "use");
  use.setAttribute("href", "#" + id);
  svg.append(use);
  svg.classList.add(["box", "cube", "cosmos", "servicebus", "eventgrid", "folder", "queues", "tables"].includes(id) ? "glyph" : "icon");
  svg.setAttribute("aria-hidden", "true");
  return svg;
}
function button(label, action, symbol, cls, compact = false) {
  const node = el("button", compact ? "" : label, cls);
  node.type = "button";
  if (symbol) node.prepend(icon(symbol));
  if (compact) {
    node.title = label;
    node.setAttribute("aria-label", label);
  }
  node.onclick = action;
  return node;
}
function panel(title) {
  $("#heading").textContent = title;
  $("#error").textContent = "";
  content.replaceChildren();
  if (!dialog.open) dialog.showModal();
}
function copy(label, value, compact = false) {
  const node = button(label, async () => {
    try {
      await navigator.clipboard.writeText(value);
      node.replaceChildren(t("Copied"));
      setTimeout(() => node.replaceChildren(icon("copy"), compact ? "" : label), 1400);
    } catch {
      window.prompt(t("Copy this value"), value);
    }
  }, "copy", "", compact);
  return node;
}
function pairs(entries) {
  const dl = el("dl");
  for (const [key, value] of Object.entries(entries)) {
    if (value != null && value !== "") dl.append(el("dt", key), el("dd", value));
  }
  return dl;
}
function field(form, text, value = "") {
  const label = el("label", text);
  const input = el("input");
  input.value = value;
  label.append(input);
  form.append(label);
  return input;
}
function mutation(title, submit, danger = false, cancel = () => dialog.close()) {
  panel(title);
  const form = el("form");
  const buttons = el("div", null, "pair");
  const save = el("button", submit, danger ? "danger" : "primary");
  const cancelButton = button(t("Cancel"), cancel);
  buttons.append(save, cancelButton);
  content.append(form);
  return (action, ...fields) => {
    form.append(...fields, buttons);
    form.onsubmit = async event => {
      event.preventDefault();
      if (form.inert) return;
      form.inert = true;
      $("#close").disabled = true;
      $("#error").textContent = "";
      try {
        await action();
        if (form.isConnected && dialog.open) {
          dialog.close();
          dialog.dispatchEvent(new Event("saved"));
        }
      } catch (e) {
        if (form.isConnected) $("#error").textContent = e.message.includes("PopReceiptMismatch")
          ? t("The receipt is stale. Another client received or updated this message. Close and refresh.")
          : e.message;
      } finally {
        $("#close").disabled = false;
        form.inert = false;
        if (dialog.open && form.isConnected && $("#error").textContent) {
          const field = form.querySelector("input:enabled:not([readonly]), textarea:enabled:not([readonly]), select:enabled");
          (field || cancelButton).focus();
        }
      }
    };
    return form;
  };
}

export { $, dialog, content, el, icon, button, panel, copy, pairs, field, mutation };
