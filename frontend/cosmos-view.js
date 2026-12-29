import * as api from "./cosmos.js";
import { $, el, button, field, icon, panel, content, mutation, copy } from "./ui.js";
import { language, translator } from "./i18n.js";

const t = translator({
  "Databases": "Bases de datos",
  "New document": "Nuevo documento",
  "Create container": "Crear contenedor",
  "Create database": "Crear base de datos",
  "Read-only results. Reset to edit documents.": "Resultados de solo lectura. Restablece la consulta para editar documentos.",
  "All partitions": "Todas las particiones",
  "Container changed while loading.": "El contenedor cambió durante la carga.",
  "Edit document": "Editar documento",
  "Save": "Guardar",
  "Create": "Crear",
  "Document JSON": "JSON del documento",
  "The ID and partition key cannot change.": "No se pueden cambiar el identificador ni la clave de partición.",
  "Enter a unique string ID within the partition.": "Escribe un identificador de texto único dentro de la partición.",
  "Partition key: ": "Clave de partición: ",
  "Container ID": "Id. del contenedor",
  "Database ID": "Id. de la base de datos",
  "Partition key path": "Ruta de la clave de partición",
  "Use a document property path such as /tenant or /org/key.": "Usa la ruta de una propiedad del documento, como /tenant u /org/key.",
  "Delete document": "Eliminar documento",
  "Delete container": "Eliminar contenedor",
  "Delete database": "Eliminar base de datos",
  "Delete": "Eliminar",
  ". This cannot be undone.": ". Esta acción no se puede deshacer.",
  "This permanently deletes the container and all its contents.": "Se eliminarán permanentemente el contenedor y todo su contenido.",
  "This permanently deletes the database and all its contents.": "Se eliminarán permanentemente la base de datos y todo su contenido.",
  "Query result": "Resultado de la consulta",
  "Copy JSON": "Copiar JSON",
  "Copy result": "Copiar resultado",
  "Result JSON": "JSON del resultado",
  "Document ID": "Id. del documento",
  "Partition key": "Clave de partición",
  "Last modified": "Última modificación",
  "Actions": "Acciones",
  "All partitions · Key path: ": "Todas las particiones · Ruta de la clave: ",
  "Edit ": "Editar ",
  "Delete ": "Eliminar ",
  "No matches on this page": "No hay coincidencias en esta página",
  "Choose Next to continue searching.": "Selecciona Siguiente para continuar la búsqueda.",
  "No results": "Sin resultados",
  "Change the query or reset to browse all documents.": "Cambia o restablece la consulta para ver todos los documentos.",
  "No documents yet": "Aún no hay documentos",
  "Create a JSON document in this container.": "Crea un documento JSON en este contenedor.",
  "No containers yet": "Aún no hay contenedores",
  "Create a container and choose its partition key path.": "Crea un contenedor y elige la ruta de su clave de partición.",
  "No databases yet": "Aún no hay bases de datos",
  "Create a database to start storing documents.": "Crea una base de datos para empezar a almacenar documentos."
});

export async function load(view, go, keepDrafts) {
  const { database, collection, sql } = view;
  const crumbs = $("#crumbs");
  crumbs.replaceChildren(button("Cosmos DB", () => go()), "›", button(t("Databases"), () => go()));
  if (database) crumbs.append("›", button(database, () => go(database)));
  if (collection) crumbs.append("›", el("span", collection));
  $("h1").textContent = collection || database || t("Databases");
  document.title = $("h1").textContent + " | Azemu";
  const add = collection ? t("New document") : database ? t("Create container") : t("Create database");
  $("#add").replaceChildren(icon("plus"), add);
  $("#add").hidden = !!sql;
  $("#query").hidden = !collection;
  if (collection) {
    if (!keepDrafts) $("#sql").value = sql || api.defaultSQL;
    $("#query").onsubmit = event => {
      event.preventDefault();
      go(database, collection, $("#sql").value.trim());
    };
    $("#reset-query").onclick = () => go(database, collection);
    $("#query-note").textContent = sql ? t("Read-only results. Reset to edit documents.") : t("All partitions");
  }
  const [page, metadata] = await Promise.all([
    api.page(view, view.marker), collection && api.container(view),
  ]);
  if (metadata) {
    if (metadata._rid !== page.parentRid) throw Error(t("Container changed while loading."));
    view.path = metadata.partitionKey.paths[0];
  }
  view.parentRid = page.parentRid;
  return page;
}

function initialDocument(path) {
  if (path === "/id") return { id: "" };
  const keys = path.slice(1).split("/");
  return { id: "", ...keys.reduceRight((value, key) => ({ [key]: value }), "") };
}

function editor(view, item) {
  const finish = mutation(item ? t("Edit document") : t("New document"), item ? t("Save") : t("Create"));
  const label = el("label", t("Document JSON"));
  const input = el("textarea");
  input.className = "document-json";
  input.spellcheck = false;
  input.required = true;
  const { _rid, _self, _etag, _ts, _attachments, ...document } = item || initialDocument(view.path);
  input.value = api.formatJSON(document);
  label.append(input);
  const hint = item ? t("The ID and partition key cannot change.") : t("Enter a unique string ID within the partition.");
  finish(() => api.save(view, input.value, item), label, el("small", t("Partition key: ") + view.path + ". " + hint));
  input.focus();
}

export function add(view) {
  if (view.collection) return editor(view);
  const finish = mutation(view.database ? t("Create container") : t("Create database"), t("Create"));
  const fields = el("div", null, "fields");
  const id = field(fields, view.database ? t("Container ID") : t("Database ID"));
  id.required = true;
  let path;
  if (view.database) {
    path = field(fields, t("Partition key path"), "/tenant");
    path.required = true;
    fields.append(el("small", t("Use a document property path such as /tenant or /org/key.")));
  }
  finish(() => api.create(view, id.value, path?.value), fields);
  id.focus();
}

function confirmDelete(view, item, key) {
  const title = view.collection ? t("Delete document") : view.database ? t("Delete container") : t("Delete database");
  const warning = view.collection ? t("Partition key: ") + key + t(". This cannot be undone.")
    : view.database ? t("This permanently deletes the container and all its contents.")
    : t("This permanently deletes the database and all its contents.");
  const finish = mutation(title, t("Delete"), true);
  finish(() => api.remove(view, item), el("b", item.id), el("p", warning, "warning"));
}

function resultRow(item) {
  const row = el("tr");
  const cell = el("td");
  const preview = JSON.stringify(item);
  cell.append(button(preview.length > 100 ? preview.slice(0, 100) + "…" : preview, () => {
    const json = api.formatJSON(item);
    panel(t("Query result"));
    content.append(el("pre", json), copy(t("Copy JSON"), json));
  }, null, "link"));
  const actions = el("td");
  actions.append(copy(t("Copy result"), preview, true));
  row.append(cell, actions);
  return row;
}

export function grid(view, items, go, next) {
  const { database, collection, sql } = view;
  const entry = id => button(id, () => go(id), "cube");
  const tree = $("#tree");
  if (!database) tree.replaceChildren(...items.map(item => entry(item.id)));
  else if (!Array.from(tree.children).some(b => b.textContent === database)) tree.replaceChildren(entry(database));
  for (const b of tree.children) b.classList.toggle("current", b.textContent === database);
  const columns = sql ? [t("Result JSON")] : collection ? [t("Document ID"), t("Partition key"), t("Last modified")]
    : database ? [t("Container ID"), t("Partition key path"), t("Last modified")] : [t("Database ID"), t("Last modified")];
  const head = el("tr");
  for (const name of [...columns, t("Actions")]) head.append(el("th", name));
  $("thead").replaceChildren(head);
  if (collection && !sql) $("#query-note").textContent = t("All partitions · Key path: ") + view.path;
  for (const item of items) {
    if (sql) {
      $("tbody").append(resultRow(item));
      continue;
    }
    const row = el("tr");
    const first = el("td");
    const open = () => collection ? editor(view, item) : database ? go(database, item.id) : go(item.id);
    const key = collection ? JSON.stringify(api.partition(item, view.path)) ?? "undefined" : null;
    const target = collection ? item.id + ", " + t("Partition key: ") + key : item.id;
    const link = button(item.id, open, collection ? "file" : database ? "box" : "cube", "link");
    if (collection) link.setAttribute("aria-label", target);
    first.append(link);
    row.append(first);
    if (database) row.append(el("td", key ?? item.partitionKey.paths[0]));
    const actions = el("div", null, "actions");
    if (collection) actions.append(button(t("Edit ") + target, open, "edit", "", true));
    actions.append(button(t("Delete ") + target, () => confirmDelete(view, item, key), "trash", "", true));
    const last = el("td");
    last.append(actions);
    row.append(el("td", new Date(item._ts * 1000).toLocaleString(language === "es" ? "es" : undefined)), last);
    $("tbody").append(row);
  }
  if (sql && next) return [t("No matches on this page"), t("Choose Next to continue searching.")];
  if (sql) return [t("No results"), t("Change the query or reset to browse all documents.")];
  if (collection) return [t("No documents yet"), t("Create a JSON document in this container.")];
  if (database) return [t("No containers yet"), t("Create a container and choose its partition key path.")];
  return [t("No databases yet"), t("Create a database to start storing documents.")];
}
