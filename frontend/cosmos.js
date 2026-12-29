import { request } from "./api.js";
import { translator } from "./i18n.js";

const t = translator({
  "Use a nonempty ID without path separators, ?, # or dot segments.": "Usa un identificador no vacío, sin separadores de ruta, signos ? o # ni segmentos . o ..",
  "This browser cannot display large numbers exactly. Use a newer browser or the SDK.": "Este navegador no puede mostrar números grandes con precisión. Usa un navegador más reciente o el SDK.",
  "Missing parent version. Refresh and try again.": "Falta la versión del recurso principal. Actualiza la vista e inténtalo de nuevo.",
  "The partition key must be a scalar.": "La clave de partición debe ser un valor escalar.",
  "Query results are read-only.": "Los resultados de la consulta son de solo lectura.",
  "Unsafe partition key.": "La clave de partición excede el intervalo numérico seguro.",
  "Missing resource version. Refresh and try again.": "Falta la versión del recurso. Actualiza la vista e inténtalo de nuevo.",
  "Use strings for numbers outside JavaScript’s safe integer range.": "Usa cadenas de texto para los números que excedan el intervalo de enteros seguros de JavaScript.",
  "The document ID and partition key cannot change.": "No se pueden cambiar el identificador del documento ni la clave de partición."
});

export const defaultSQL = "SELECT * FROM c";
const json = { "Content-Type": "application/json" };

function segment(id) {
  if (typeof id !== "string" || !id || id === "." || id === ".." || /[/\\?#\p{Cc}]/u.test(id)) {
    throw Error(t("Use a nonempty ID without path separators, ?, # or dot segments."));
  }
  return encodeURIComponent(id);
}

function feed({ database, collection }) {
  let path = "/api/cosmos/dbs";
  if (database) path += "/" + segment(database) + "/colls";
  if (collection) path += "/" + segment(collection) + "/docs";
  return path;
}

export async function container(view) {
  const response = await request(feed({ database: view.database }) + "/" + segment(view.collection));
  return response.json();
}

function parsePage(text) {
  // Only pay for a reviver when the response might contain a large integer.
  if (!/[0-9]{16}/.test(text)) return JSON.parse(text);
  return JSON.parse(text, (_, value, context) => {
    if (typeof value !== "number" || Math.abs(value) <= Number.MAX_SAFE_INTEGER) return value;
    if (!context?.source || !JSON.rawJSON) {
      throw Error(t("This browser cannot display large numbers exactly. Use a newer browser or the SDK."));
    }
    return JSON.rawJSON(context.source);
  });
}

export function formatJSON(item) {
  const compact = JSON.stringify(item);
  // Indentation can multiply the size of deeply nested arrays.
  return compact.length > 4096 ? compact : JSON.stringify(item, null, 2);
}

export async function page(view, marker) {
  const headers = { "x-ms-max-item-count": "25" };
  if (marker) headers["x-ms-continuation"] = marker;
  let response;
  if (view.collection) {
    response = await request(feed(view), "POST", {
      ...headers, "Content-Type": "application/query+json",
      "x-ms-documentdb-isquery": "true", "x-ms-documentdb-query-enablecrosspartition": "true",
    }, JSON.stringify({ query: view.sql || defaultSQL }));
  } else {
    response = await request(feed(view), "GET", headers);
  }
  const data = parsePage(await response.text());
  const items = view.collection ? data.Documents : view.database ? data.DocumentCollections : data.Databases;
  return { items, next: response.headers.get("x-ms-continuation"), parentRid: data._rid };
}

function parentHeader(view) {
  if (!view.parentRid) throw Error(t("Missing parent version. Refresh and try again."));
  return { "X-Azemu-Parent-Rid": view.parentRid };
}

export async function create(view, id, path) {
  segment(id);
  const data = { id };
  if (view.database) data.partitionKey = { kind: "Hash", paths: [path] };
  const headers = view.database ? { ...json, ...parentHeader(view) } : json;
  await request(feed(view), "POST", headers, JSON.stringify(data));
}

export function partition(item, path) {
  let key = item;
  for (const part of path.slice(1).split("/")) {
    if (!key || typeof key !== "object" || Array.isArray(key) || !Object.hasOwn(key, part)) return undefined;
    key = key[part];
  }
  if (key !== null && typeof key === "object") throw Error(t("The partition key must be a scalar."));
  return key;
}

function routing(view, item) {
  if (view.sql) throw Error(t("Query results are read-only."));
  const key = partition(item, view.path);
  if (typeof key === "number" && Math.abs(key) > Number.MAX_SAFE_INTEGER) throw Error(t("Unsafe partition key."));
  const ascii = JSON.stringify([key === undefined ? {} : key])
    .replace(/[^\x20-\x7e]/g, ch => "\\u" + ch.charCodeAt(0).toString(16).padStart(4, "0"));
  return { "x-ms-documentdb-partitionkey": ascii };
}

function condition(item) {
  if (!/^"[^"]+"$/.test(item._etag)) throw Error(t("Missing resource version. Refresh and try again."));
  return { "If-Match": item._etag };
}

export async function save(view, text, original) {
  const item = JSON.parse(text, (_, value) => {
    if (typeof value === "number" && (!Number.isFinite(value) || Math.abs(value) > Number.MAX_SAFE_INTEGER)) {
      throw Error(t("Use strings for numbers outside JavaScript’s safe integer range."));
    }
    return value;
  });
  const id = segment(item?.id);
  const headers = { ...json, ...routing(view, item) };
  if (original) {
    if (item.id !== original.id || partition(item, view.path) !== partition(original, view.path)) {
      throw Error(t("The document ID and partition key cannot change."));
    }
    Object.assign(headers, condition(original));
  } else {
    Object.assign(headers, parentHeader(view));
  }
  await request(feed(view) + (original ? "/" + id : ""), original ? "PUT" : "POST", headers, JSON.stringify(item));
}

export async function remove(view, item) {
  const headers = condition(item);
  if (view.collection) Object.assign(headers, routing(view, item));
  await request(feed(view) + "/" + segment(item.id), "DELETE", headers);
}
