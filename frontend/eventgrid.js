import { request } from "./api.js";
import { translator } from "./i18n.js";
import { $, button, content, copy, el, icon, mutation, pairs, panel } from "./ui.js";

const t = translator({
  "Topics": "Temas", "Topic": "Tema", "Schema": "Esquema", "Events": "Eventos",
  "Event ID": "ID del evento", "Sequence": "Secuencia", "Type": "Tipo", "Subject": "Asunto",
  "Time": "Fecha y hora", "Event details": "Detalles del evento", "Copy JSON": "Copiar JSON",
  "Subscriptions": "Suscripciones", "Subscription": "Suscripción", "Filter": "Filtro",
  "Endpoint origin": "Origen del punto de conexión", "Cursor": "Cursor", "Dead letters": "Eventos no entregados",
  "Loading…": "Cargando…", "Close and refresh.": "Cierra el panel y actualiza la lista.",
  "Publish events": "Publicar eventos", "Publish": "Publicar", "JSON array": "Arreglo JSON",
  "Check the batch and try again.": "Revisa el lote e inténtalo de nuevo.",
  "This page is empty": "Esta página está vacía", "Choose Next to continue.": "Selecciona Siguiente para continuar.",
  "No topics yet": "Aún no hay temas", "No subscriptions yet": "Aún no hay suscripciones",
  "Configure topics at startup.": "Configura los temas al iniciar el emulador.",
  "Configure subscriptions at startup.": "Configura las suscripciones al iniciar el emulador.",
  "No events yet": "Aún no hay eventos", "Publish events to see them here.": "Publica eventos para verlos aquí.",
});

export function route(params) {
  const topic = params.get("topic")?.toLowerCase();
  if (!topic) return {};
  return params.get("subscriptions") === "1" ? {topic, subscriptions:"1"} : {topic};
}

const url = target => "/api/eventgrid?" + new URLSearchParams(target);

export async function page(target, marker) {
  return (await request(url(marker ? {...target, marker} : target))).json();
}

export async function read(topic, sequence) {
  return (await request(url({topic, sequence}))).text();
}

export function publish(topic, schema, body) {
  const type = schema === "CloudEvent" ? "application/cloudevents-batch+json" : "application/json";
  return request(url({topic}), "POST", {"Content-Type": type}, body);
}

export function add({grid: {topic}, schema}) {
  const save = mutation(t("Publish events"), t("Publish"));
  const label = el("label", t("JSON array"));
  const input = el("textarea");
  input.required = true;
  input.spellcheck = false;
  input.placeholder = schema === "CloudEvent"
    ? '[{"specversion":"1.0","id":"1","source":"/demo","type":"Demo.Created","data":{}}]'
    : '[{"id":"1","subject":"/demo","eventType":"Demo.Created","eventTime":"2026-01-01T00:00:00Z","dataVersion":"1","data":{}}]';
  label.append(input);
  save(async () => {
    try {
      await publish(topic, schema, input.value);
    } catch (error) {
      throw Error(error.message + ". " + (error.status === 400 || error.status === 413
        ? t("Check the batch and try again.") : t("Close and refresh.")));
    }
  }, pairs({[t("Topic")]:topic, [t("Schema")]:schema}), label);
  input.focus();
}

async function details(topic, {sequence, id}) {
  panel(t("Event details"));
  const preview = el("div", t("Loading…"));
  preview.setAttribute("role", "status");
  content.append(pairs({[t("Topic")]:topic, [t("Event ID")]:id, [t("Sequence")]:sequence}), preview);
  try {
    const raw = await read(topic, sequence);
    preview.replaceChildren(el("pre", raw), copy(t("Copy JSON"), raw));
  } catch (error) {
    preview.textContent = error.message + ". " + t("Close and refresh.");
  }
}

function subscription(topic, item, goBlob) {
  panel(item.name);
  content.append(pairs({[t("Topic")]:topic, [t("Endpoint origin")]:item.endpoint, [t("Cursor")]:item.cursor}),
    el("b", t("Filter")), el("pre", JSON.stringify(item.filter, null, 2)));
  if (item.deadLetterContainer) {
    const folder = topic + "/" + item.name + "/";
    content.append(button(t("Dead letters") + ": " + item.deadLetterContainer + "/" + folder,
      () => goBlob(item.deadLetterContainer, folder), "folder", "link"));
  }
}

export function prepare({topic, subscriptions}, go) {
  const crumbs = $("#crumbs");
  crumbs.replaceChildren(button("Event Grid", () => go()), "›", button(t("Topics"), () => go()));
  if (topic) crumbs.append("›", button(topic, () => go({topic})), "›", el("span", subscriptions ? t("Subscriptions") : t("Events")));
  $("h1").textContent = topic || t("Topics");
  document.title = $("h1").textContent + " | Event Grid | Azemu";
  $("#add").hidden = !topic || !!subscriptions;
  $("#add").replaceChildren(icon("plus"), t("Publish events"));
  const toggle = $("#grid-switch");
  toggle.hidden = !topic;
  toggle.textContent = subscriptions ? t("Events") : t("Subscriptions");
  toggle.onclick = () => go(subscriptions ? {topic} : {topic, subscriptions:"1"});
  const columns = !topic ? ["Topic", "Schema"] : subscriptions ? ["Subscription", "Endpoint origin", "Cursor"]
    : ["Event ID", "Type", "Subject", "Time", "Sequence"];
  const head = el("tr");
  for (const label of columns) head.append(el("th", t(label)));
  $("thead").replaceChildren(head);
  const tree = $("#tree");
  if (!topic) tree.replaceChildren();
  else if (![...tree.children].some(node => node.textContent === topic)) {
    tree.replaceChildren(button(topic, () => go({topic}), "eventgrid"));
  }
  for (const node of tree.children) node.classList.toggle("current", node.textContent === topic);
}

export function grid({grid: {topic, subscriptions}}, items, go, next, goBlob) {
  $("#add").disabled = false;
  for (const item of items) {
    const row = el("tr");
    const first = el("td");
    row.append(first);
    if (!topic) {
      const open = () => go({topic:item.name});
      $("#tree").append(button(item.name, open, "eventgrid"));
      first.append(button(item.name, open, "eventgrid", "link"));
      row.append(el("td", item.schema));
    } else if (subscriptions) {
      first.append(button(item.name, () => subscription(topic, item, goBlob), "eventgrid", "link"));
      row.append(el("td", item.endpoint), el("td", item.cursor));
    } else {
      const open = button("", () => details(topic, item), "eventgrid", "link");
      open.append(el("span", item.id, "message"));
      open.setAttribute("aria-label", item.id + ", " + t("Sequence") + " " + item.sequence);
      first.append(open);
      for (const value of [item.type, item.subject, item.time]) {
        row.append(el("td", value ?? "—", "message message-cell"));
      }
      row.append(el("td", item.sequence));
    }
    $("tbody").append(row);
  }
  if (next) return [t("This page is empty"), t("Choose Next to continue.")];
  if (!topic) return [t("No topics yet"), t("Configure topics at startup.")];
  if (subscriptions) return [t("No subscriptions yet"), t("Configure subscriptions at startup.")];
  return [t("No events yet"), t("Publish events to see them here.")];
}
