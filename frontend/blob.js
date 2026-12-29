import { translator } from "./i18n.js";
import { failure, request } from "./api.js";

const t = translator({
  "Missing blob ETag. Refresh before deleting.": "Falta el ETag del blob. Actualiza la lista antes de eliminarlo."
});

const adapter = "/api/blob";

export function url(endpoint, container, name = "") {
  const parts = [container];
  if (name) parts.push(...name.split("/"));
  // Browsers normalize dot segments before sending the request.
  if (!container || container.includes("/") || parts.some(part => part === "." || part === "..")) {
    throw failure(400, "InvalidResourceName");
  }
  return endpoint.replace(/\/$/, "") + "/" + parts.map(encodeURIComponent).join("/");
}

export async function config() {
  return (await request("/api/config")).json();
}

export async function list(container = "", prefix = "", marker = "") {
  const path = container ? url(adapter, container) : adapter + "/";
  let query = "?comp=list&maxresults=50";
  if (container) query += "&restype=container";
  if (prefix) query += "&prefix=" + encodeURIComponent(prefix);
  if (marker) query += "&marker=" + encodeURIComponent(marker);
  const response = await request(path + query);
  const xml = new DOMParser().parseFromString(await response.text(), "application/xml");
  if (xml.documentElement.localName !== "EnumerationResults") throw failure(502, "InvalidListing");
  const items = Array.from(xml.querySelectorAll(container ? "Blob" : "Container"), entry => {
    const name = entry.querySelector("Name");
    const field = tag => entry.querySelector(tag)?.textContent || "";
    return {
      name: name.getAttribute("Encoded") === "true" ? decodeURIComponent(name.textContent) : name.textContent,
      size: Number(field("Content-Length")),
      modified: field("Last-Modified"),
      type: field("Content-Type"),
      etag: field("Etag"),
    };
  });
  return { items, next: xml.querySelector("NextMarker").textContent };
}

export async function create(container) {
  await request(url(adapter, container) + "?restype=container", "PUT");
}

export async function remove(container, name = "", etag) {
  if (name && !etag) throw Error(t("Missing blob ETag. Refresh before deleting."));
  const path = url(adapter, container, name) + (name ? "" : "?restype=container");
  await request(path, "DELETE", name ? { "If-Match": etag } : {});
}

export async function upload(container, name, file, overwrite = false) {
  if (file.size > 8 * 1024 * 1024) throw failure(413, "RequestBodyTooLarge");
  const headers = {
    "x-ms-blob-type": "BlockBlob",
    "Content-Type": file.type || "application/octet-stream",
  };
  if (!overwrite) headers["If-None-Match"] = "*";
  await request(url(adapter, container, name), "PUT", headers, file);
}

export async function properties(container, name) {
  const { headers } = await request(url(adapter, container, name), "HEAD");
  return {
    size: Number(headers.get("content-length")),
    modified: headers.get("last-modified"),
    type: headers.get("content-type"),
    etag: headers.get("etag"),
    encoding: headers.get("x-azemu-content-encoding"),
    language: headers.get("content-language"),
    md5: headers.get("content-md5"),
    disposition: headers.get("x-azemu-content-disposition"),
    cache: headers.get("x-azemu-cache-control"),
  };
}

export async function read(container, name, etag) {
  const response = await request(url(adapter, container, name), "GET", { "If-Match": etag });
  return response.blob();
}
