import { request } from "./api.js";
import { language, translator } from "./i18n.js";
import { $, button, content, copy, el, field, icon, mutation, pairs, panel } from "./ui.js";

const t = translator({
  "Queues": "Colas", "Topics": "Temas", "Subscriptions": "Suscripciones",
  "Queue": "Cola", "Topic": "Tema", "Subscription": "Suscripción",
  "Create queue": "Crear cola", "Create topic": "Crear tema", "Create subscription": "Crear suscripción",
  "Name": "Nombre", "Actions": "Acciones", "Create": "Crear", "Delete": "Eliminar",
  "Delete ": "Eliminar ", "Send message": "Enviar mensaje", "Send": "Enviar",
  "Active messages": "Mensajes activos", "Dead-letter messages": "Mensajes no entregados",
  "Message": "Mensaje", "Sequence": "Secuencia", "Deliveries": "Entregas",
  "Message details": "Detalles del mensaje", "Message ID": "ID del mensaje",
  "Encoding": "Codificación", "Locked until": "Bloqueado hasta", "Expires": "Expiración",
  "Reason": "Motivo", "Description": "Descripción", "Copy message ": "Copiar mensaje ",
  "(Empty message)": "(Mensaje vacío)",
  "This page is empty": "Esta página está vacía", "Choose Next to continue.": "Selecciona Siguiente para continuar.",
  "No messages": "No hay mensajes", "Refresh to check for new messages.": "Actualiza para buscar mensajes nuevos.",
  "No queues yet": "Aún no hay colas", "Create a queue to send messages.": "Crea una cola para enviar mensajes.",
  "No topics yet": "Aún no hay temas", "Create a topic to publish messages.": "Crea un tema para publicar mensajes.",
  "No subscriptions yet": "Aún no hay suscripciones",
  "Create a subscription before sending messages.": "Crea una suscripción antes de enviar mensajes.",
  "This permanently deletes the topic, its subscriptions and all their messages.": "Se eliminarán permanentemente el tema, sus suscripciones y todos sus mensajes.",
  "This permanently deletes the resource and all its messages.": "Se eliminarán permanentemente el recurso y todos sus mensajes.",
  "The resource changed. Close and refresh.": "El recurso cambió. Cierra el panel y actualiza la lista.",
  "Choose a different name.": "Elige otro nombre.",
  "Check the input and try again.": "Revisa los datos e inténtalo de nuevo.",
  "UTF-8 text up to 64 KiB.": "Texto UTF-8 de hasta 64 KiB.",
});

export function route(params) {
  const kind = params.get("kind") === "topic" ? "topic" : "queue";
  const target = {kind};
  if (params.get("name")) {
    target.name = params.get("name");
    if (kind === "topic" && params.get("subscription")) target.subscription = params.get("subscription");
    if (isPeek(target) && params.get("dlq") === "1") target.dlq = "1";
  }
  return target;
}

export function isPeek({kind, name, subscription}) {
  return kind === "queue" ? !!name : !!subscription;
}

const endpoint = "/api/servicebus?";
export async function page(target, marker) {
  const query = new URLSearchParams(target);
  if (marker) query.set("marker", marker);
  return (await request(endpoint + query)).json();
}

export async function change(method, target, id, body) {
  const query = new URLSearchParams(target);
  if (method !== "PUT" || target.subscription) {
    if (!id) throw Error(t("The resource changed. Close and refresh."));
    query.set("id", id);
  }
  if (body && new TextEncoder().encode(body).length > 65536) throw Error(t("UTF-8 text up to 64 KiB."));
  try {
    await request(endpoint + query, method, {}, body);
  } catch (error) {
    const help = [404, 412].includes(error.status) ? t("The resource changed. Close and refresh.")
      : error.status === 409 ? t("Choose a different name.") : t("Check the input and try again.");
    throw Error(error.message + ". " + help);
  }
}

function createLabel({kind, name}) {
  return name ? t("Create subscription") : kind === "topic" ? t("Create topic") : t("Create queue");
}

export function add({bus, generation}) {
  if (isPeek(bus)) return send(bus, generation);
  const save = mutation(createLabel(bus), t("Create"));
  const label = el("div");
  const input = field(label, t("Name"));
  input.required = true;
  const key = bus.name ? "subscription" : "name";
  if (bus.name) label.prepend(identity(bus));
  save(() => change("PUT", {...bus, [key]: input.value}, generation), label);
  input.focus();
}

function send(target, id) {
  const save = mutation(t("Send message"), t("Send"));
  const label = el("label", t("Message"));
  const input = el("textarea");
  input.required = true;
  label.append(input);
  save(() => change("POST", target, id, input.value),
    identity(target), label, el("small", t("UTF-8 text up to 64 KiB.")));
  input.focus();
}

function identity({kind, name, subscription}) {
  return pairs({[kind === "topic" ? t("Topic") : t("Queue")]: name, [t("Subscription")]: subscription});
}

function remove(target, id) {
  const save = mutation(t("Delete ") + (target.subscription || target.name), t("Delete"), true);
  const warning = target.kind === "topic" && !target.subscription
    ? t("This permanently deletes the topic, its subscriptions and all their messages.")
    : t("This permanently deletes the resource and all its messages.");
  save(() => change("DELETE", target, id), identity(target), el("p", warning, "warning"));
}

export function prepare(target, go) {
  const {kind, name, subscription, dlq} = target;
  const peek = isPeek(target);
  const group = kind === "topic" ? t("Topics") : t("Queues");
  const tree = $("#tree");
  tree.replaceChildren();
  for (const key of ["queue", "topic"]) {
    const node = button(key === "queue" ? t("Queues") : t("Topics"), () => go({kind: key}), "servicebus");
    node.classList.toggle("current", key === kind);
    tree.append(node);
  }
  const crumbs = $("#crumbs");
  crumbs.replaceChildren(button("Service Bus", () => go()), "›", button(group, () => go({kind})));
  if (name) crumbs.append("›", button(name, () => go({kind, name})));
  if (subscription) crumbs.append("›", el("span", subscription));
  if (peek) crumbs.append("›", el("span", dlq ? t("Dead-letter messages") : t("Active messages")));
  else if (name) crumbs.append("›", el("span", t("Subscriptions")));
  $("h1").textContent = subscription || name || group;
  document.title = $("h1").textContent + " | Service Bus | Azemu";
  $("#add").hidden = !!(subscription || dlq);
  $("#add").replaceChildren(icon("plus"), peek ? t("Send message") : createLabel(target));
  $("#bus-send").hidden = !name || peek;
  $("#bus-send").disabled = true;
  const toggle = $("#bus-switch");
  toggle.hidden = !peek;
  toggle.textContent = dlq ? t("Active messages") : t("Dead-letter messages");
  toggle.onclick = () => go({...target, dlq: dlq ? "" : "1"});
  const head = el("tr");
  const columns = peek ? [t("Message"), t("Sequence"), t("Deliveries")] : [t("Name")];
  for (const label of [...columns, t("Actions")]) head.append(el("th", label));
  $("thead").replaceChildren(head);
}

function details(target, item) {
  panel(t("Message details"));
  const date = ms => ms == null ? null : new Date(ms).toLocaleString(language);
  content.append(identity(target), pairs({
    [t("Sequence")]: item.sequence, [t("Message ID")]: item.messageId,
    [t("Deliveries")]: item.deliveryCount, [t("Encoding")]: item.encoding,
    [t("Locked until")]: date(item.lockedUntil), [t("Expires")]: date(item.expires),
    [t("Reason")]: item.reason, [t("Description")]: item.description,
  }), el("pre", item.body), copy(t("Copy message ") + item.sequence, item.body));
}

export function grid({bus, generation}, items, go, next) {
  const peek = isPeek(bus);
  $("#add").disabled = !!bus.name && !generation;
  $("#bus-send").disabled = !generation;
  $("#bus-send").onclick = () => send(bus, generation);
  for (const item of items) {
    const row = el("tr");
    const first = el("td");
    const actions = el("div", null, "actions");
    row.append(first);
    if (peek) {
      const open = button("", () => details(bus, item), "servicebus", "link");
      open.append(el("span", item.body.slice(0, 100) || t("(Empty message)"), "message"));
      open.setAttribute("aria-label", t("Message") + " " + item.sequence + ": " + open.textContent);
      first.className = "message-cell";
      first.append(open);
      row.append(el("td", item.sequence), el("td", item.deliveryCount));
      actions.append(copy(t("Copy message ") + item.sequence, item.body, true));
    } else {
      const target = bus.name ? {...bus, subscription: item.name} : {...bus, name: item.name};
      const label = bus.name ? bus.name + "/" + item.name : item.name;
      first.append(button(item.name, () => go(target), "servicebus", "link"));
      actions.append(button(t("Delete ") + label, () => remove(target, item.id), "trash", "", true));
    }
    const last = el("td");
    last.append(actions);
    row.append(last);
    $("tbody").append(row);
  }
  if (!items.length && next) return [t("This page is empty"), t("Choose Next to continue.")];
  if (peek) return [t("No messages"), t("Refresh to check for new messages.")];
  if (bus.name) return [t("No subscriptions yet"), t("Create a subscription before sending messages.")];
  return bus.kind === "topic" ? [t("No topics yet"), t("Create a topic to publish messages.")]
    : [t("No queues yet"), t("Create a queue to send messages.")];
}
