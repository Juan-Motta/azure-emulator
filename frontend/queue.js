import { translator } from "./i18n.js";
import { failure, request } from "./api.js";

const t = translator({
  "Missing queue generation. Refresh before continuing.": "Falta el identificador de generación de la cola. Actualiza la lista antes de continuar."
});

const adapter = "/api/queue/";
const xmlHeaders = { "Content-Type": "application/xml" };

function segment(value) {
  if (!value || value === "." || value === ".." || /[/\\]/.test(value)) {
    throw failure(400, "InvalidResourceName");
  }
  return encodeURIComponent(value);
}

async function load(path, root) {
  const response = await request(path);
  const xml = new DOMParser().parseFromString(await response.text(), "application/xml");
  if (xml.documentElement.localName !== root) throw failure(502, "InvalidQueueResponse");
  return {xml, headers: response.headers};
}

export async function list(prefix = "", marker = "") {
  let query = "?comp=list&maxresults=50";
  if (prefix) query += "&prefix=" + encodeURIComponent(prefix);
  if (marker) query += "&marker=" + encodeURIComponent(marker);
  const {xml} = await load(adapter + query, "EnumerationResults");
  const items = Array.from(xml.querySelectorAll("Queue"), node => ({
    name: node.querySelector("Name").textContent,
    generation: node.getAttribute("Generation"),
  }));
  return { items, next: xml.querySelector("NextMarker").textContent };
}

export async function create(name) {
  await request(adapter + segment(name), "PUT");
}

function guard(generation) {
  if (!generation) throw failure(400, t("Missing queue generation. Refresh before continuing."));
  return { "X-Azemu-Queue-Generation": generation };
}

export async function remove(name, generation) {
  await request(adapter + segment(name), "DELETE", guard(generation));
}

function messages(name) {
  return adapter + segment(name) + "/messages";
}

export async function clear(name, generation) {
  await request(messages(name), "DELETE", guard(generation));
}

function body(text) {
  const escaped = text.replaceAll("&", "&amp;").replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;").replaceAll("\r", "&#13;");
  return `<QueueMessage><MessageText>${escaped}</MessageText></QueueMessage>`;
}

export async function send(name, text, ttl = 604800, delay = 0) {
  const query = `?messagettl=${encodeURIComponent(ttl)}&visibilitytimeout=${encodeURIComponent(delay)}`;
  await request(messages(name) + query, "POST", xmlHeaders, body(text));
}

async function read(name, query) {
  const {xml, headers} = await load(messages(name) + query, "QueueMessagesList");
  const items = Array.from(xml.querySelectorAll("QueueMessage"), node => {
    const field = tag => node.querySelector(tag)?.textContent;
    return {
      id: field("MessageId"),
      text: field("MessageText"),
      inserted: field("InsertionTime"),
      expires: field("ExpirationTime"),
      count: Number(field("DequeueCount")),
      receipt: field("PopReceipt"),
      nextVisible: field("TimeNextVisible"),
    };
  });
  return {items, generation: headers.get("X-Azemu-Queue-Generation")};
}

export async function peek(name) {
  return read(name, "?peekonly=true&numofmessages=32");
}

export async function receive(name, seconds = 30) {
  const {items} = await read(name, "?numofmessages=1&visibilitytimeout=" + encodeURIComponent(seconds));
  return items[0] ?? null;
}

function received(name, message) {
  if (!message?.receipt) throw failure(400, "MissingPopReceipt");
  return messages(name) + "/" + segment(message.id) + "?popreceipt=" + encodeURIComponent(message.receipt);
}

export async function update(name, message, text, seconds) {
  const path = received(name, message) + "&visibilitytimeout=" + encodeURIComponent(seconds);
  const { headers } = await request(path, "PUT", xmlHeaders, text === undefined ? undefined : body(text));
  return {
    ...message, text: text ?? message.text,
    receipt: headers.get("x-ms-popreceipt"),
    nextVisible: headers.get("x-ms-time-next-visible"),
  };
}

export async function deleteMessage(name, message) {
  await request(received(name, message), "DELETE");
}
