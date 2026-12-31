import { initPreferences, language, translator } from "./i18n.js";
import * as api from "./blob.js";
import * as queues from "./queue.js";
import { $, dialog, content, el, icon, button, panel, copy, pairs, field, mutation } from "./ui.js";
import * as tables from "./table.js";
import * as cosmos from "./cosmos-view.js";
import * as eventGrid from "./eventgrid.js";
import * as serviceBus from "./servicebus.js";
import * as tableView from "./table-view.js";

const t = translator({
  "Connections": "Conexiones",
  "Account": "Cuenta",
  "{service} endpoint": "Punto de conexión de {service}",
  "Copy {service} endpoint": "Copiar punto de conexión de {service}",
  "Show": "Mostrar",
  "Hide": "Ocultar",
  "Connection string": "Cadena de conexión",
  "Copy": "Copiar",
  "Language": "Idioma",
  "Public development key. Use only with local test data.": "Clave pública de desarrollo. Úsala solo con datos de prueba locales.",
  "List containers": "Listar contenedores",
  "Set AZURE_STORAGE_CONNECTION_STRING to the connection string above and install the Blob SDK.": "Asigna la cadena de conexión anterior a AZURE_STORAGE_CONNECTION_STRING e instala el SDK de Blob.",
  "Tables": "Tablas",
  "Queues": "Colas",
  "Containers": "Contenedores",
  "Folder": "Carpeta",
  "Block blob": "Blob en bloques",
  "Download ": "Descargar ",
  "Copy URL ": "Copiar URL de ",
  "Delete ": "Eliminar ",
  "Exact table name": "Nombre exacto de la tabla",
  "Filter by prefix": "Filtrar por prefijo",
  "Connecting…": "Conectando…",
  "Loading…": "Cargando…",
  "Add entity": "Agregar entidad",
  "Create table": "Crear tabla",
  "Send message": "Enviar mensaje",
  "Create queue": "Crear cola",
  "Upload": "Cargar",
  "Create container": "Crear contenedor",
  "Name": "Nombre",
  "Endpoint": "Punto de conexión",
  "Message": "Mensaje",
  "Inserted": "Inserción",
  "Expires": "Expiración",
  "Dequeue count": "Recepciones",
  "Content type": "Tipo de contenido",
  "Size": "Tamaño",
  "Last modified": "Última modificación",
  "Actions": "Acciones",
  "Could not load resources. ": "No se pudieron cargar los recursos. ",
  ". Try Refresh.": ". Prueba a actualizar la lista.",
  " shown (peek)": " en vista previa",
  " item": " elemento",
  " items": " elementos",
  " on this page": " en esta página",
  " · Open an entity for all properties": " · Abre una entidad para ver todas sus propiedades",
  "No matches": "Sin coincidencias",
  "Check the exact keys or clear the filter.": "Comprueba las claves exactas o borra el filtro.",
  "No entities yet": "Aún no hay entidades",
  "Add an entity with a partition key and a row key.": "Agrega una entidad con una clave de partición y una clave de fila.",
  "No tables yet": "Aún no hay tablas",
  "Create a table to start storing entities locally.": "Crea una tabla para almacenar entidades localmente.",
  "Try a different prefix or clear the filter.": "Prueba otro prefijo o borra el filtro.",
  "No visible messages": "No hay mensajes visibles",
  "Send a message or refresh after the visibility timeout.": "Envía un mensaje o actualiza la lista cuando termine el período de invisibilidad.",
  "No queues yet": "Aún no hay colas",
  "Create a queue to start sending messages locally.": "Crea una cola para enviar mensajes localmente.",
  "No blobs here": "No hay blobs aquí",
  "Drop a file here or choose Upload to add a blob.": "Suelta un archivo aquí o selecciona Cargar para agregar un blob.",
  "No containers yet": "Aún no hay contenedores",
  "Create a container to start storing files locally.": "Crea un contenedor para almacenar archivos localmente.",
  "Create": "Crear",
  "Queue name": "Nombre de la cola",
  "Container name": "Nombre del contenedor",
  "3–63 lowercase letters, digits and single hyphens. Start and end with a letter or digit.": "Usa de 3 a 63 letras minúsculas, dígitos o guiones no consecutivos. Empieza y termina con una letra o un dígito.",
  "Message details": "Detalles del mensaje",
  "Copy text": "Copiar texto",
  "Read-only peek. Receive the next available message to update or delete it.": "Vista previa de solo lectura. Recibe el siguiente mensaje disponible para actualizarlo o eliminarlo.",
  "(Empty message)": "(Mensaje vacío)",
  "Copy message text": "Copiar texto del mensaje",
  "Message ID": "ID del mensaje",
  "Next visible": "Próxima visibilidad",
  "Clear messages": "Vaciar mensajes",
  "Delete queue": "Eliminar cola",
  "Clear": "Vaciar",
  "Delete": "Eliminar",
  "This deletes all messages, including invisible ones, but keeps the queue.": "Se eliminarán todos los mensajes, incluso los invisibles, pero se conservará la cola.",
  "This deletes the queue and all messages, including invisible ones.": "Se eliminarán la cola y todos los mensajes, incluso los invisibles.",
  "The queue was recreated. Cancel and refresh before continuing.": "Se volvió a crear la cola. Cancela y actualiza la lista antes de continuar.",
  " (seconds)": " (segundos)",
  "Message text": "Texto del mensaje",
  "Plain text or JSON": "Texto sin formato o JSON",
  "Send to ": "Enviar a ",
  "Send": "Enviar",
  "Up to 64 KiB of UTF-8 text. Sent as entered, without Base64 encoding.": "Hasta 64 KiB de texto UTF-8. Se envía tal como se escribe, sin codificación Base64.",
  "Time to live": "Tiempo de vida",
  "Initial delay": "Retraso inicial",
  "Initial delay must be shorter than time to live.": "El retraso inicial debe ser menor que el tiempo de vida.",
  "Receive from ": "Recibir de ",
  "Receive message": "Recibir mensaje",
  "Visibility timeout": "Período de invisibilidad",
  "No messages are visible. Close and refresh to try again.": "No hay mensajes visibles. Cierra el panel y actualiza la lista para volver a intentarlo.",
  "This hides the next available message from other consumers and increments its dequeue count.": "El siguiente mensaje disponible se ocultará a otros consumidores y aumentará su contador de recepciones.",
  "Received message": "Mensaje recibido",
  "Update message": "Actualizar mensaje",
  "Message updated.": "Mensaje actualizado.",
  "Use 0 to make it visible immediately after update. Closing does not delete it.": "Usa 0 para que el mensaje sea visible justo después de actualizarlo. Cerrar el panel no lo elimina.",
  "Delete message": "Eliminar mensaje",
  "This permanently deletes the received message.": "Se eliminará definitivamente el mensaje recibido.",
  "Upload to ": "Cargar en ",
  "Upload file": "Cargar archivo",
  "Choose or drop one file": "Selecciona o suelta un archivo",
  "Block blob, up to 8 MiB": "Blob en bloques de hasta 8 MiB",
  "Folder path": "Ruta de la carpeta",
  "Optional, e.g. photos/2026": "Opcional, por ejemplo, fotos/2026",
  "Overwrite an existing blob": "Sobrescribir un blob existente",
  "Blob already exists. Choose overwrite to replace it.": "El blob ya existe. Selecciona la opción de sobrescritura para reemplazarlo.",
  "Delete blob": "Eliminar blob",
  "Delete container": "Eliminar contenedor",
  "This permanently deletes the blob.": "Se eliminará definitivamente el blob.",
  "This permanently deletes the container and all of its blobs.": "Se eliminarán definitivamente el contenedor y todos sus blobs.",
  "The blob changed. Cancel and refresh before deleting it.": "El blob cambió. Cancela y actualiza la lista antes de eliminarlo.",
  "Download": "Descargar",
  "Copy URL": "Copiar URL",
  "Type": "Tipo",
  "Encoding": "Codificación",
  "Disposition": "Disposición",
  "Cache control": "Control de caché",
  "Preview": "Vista previa",
  "Preview unavailable for this file type or size. Download to inspect it.": "No hay vista previa para este tipo o tamaño de archivo. Descárgalo para revisarlo.",
  "Drop one file at a time.": "Suelta un archivo a la vez."
});

let config, view;
const services = ["blob", "queue", "table"];
function serviceLabel(key) {
  if (key === "eventgrid") return "Event Grid";
  return key === "servicebus" ? "Service Bus" : key[0].toUpperCase() + key.slice(1);
}
function connections() {
  panel(t("Connections"));
  content.append(pairs({ [t("Account")]: config.account }));
  for (const key of services) {
    const row = el("div", null, "pair");
    const service = serviceLabel(key);
    const endpoint = t("{service} endpoint").replace("{service}", service);
    const action = t("Copy {service} endpoint").replace("{service}", language === "es" || key === "servicebus" || key === "eventgrid" ? service : key);
    row.append(el("b", endpoint), copy(action, config[key], true));
    content.append(row, el("code", config[key]));
  }
  const connection = "DefaultEndpointsProtocol=http;AccountName=" + config.account
    + ";AccountKey=" + config.key + ";BlobEndpoint=" + config.blob
    + ";QueueEndpoint=" + config.queue + ";TableEndpoint=" + config.table + ";";
  const code = el("code");
  const show = button(t("Show"), () => {
    code.hidden = !code.hidden;
    show.textContent = code.hidden ? t("Show") : t("Hide");
    code.textContent = code.hidden ? "" : connection;
  });
  code.hidden = true;
  const row = el("div", null, "pair");
  row.append(el("b", t("Connection string")), show, copy(t("Copy"), connection));
  const options = el("select");
  options.setAttribute("aria-label", language === "es" ? "Lenguaje" : t("Language"));
  const samples = {
    Python: 'import os\nfrom azure.storage.blob import BlobServiceClient\n\nclient = BlobServiceClient.from_connection_string(os.environ["AZURE_STORAGE_CONNECTION_STRING"])\nfor item in client.list_containers():\n    print(item.name)',
    JavaScript: 'const { BlobServiceClient } = require("@azure/storage-blob");\nconst client = BlobServiceClient.fromConnectionString(process.env.AZURE_STORAGE_CONNECTION_STRING, { allowInsecureConnection: true });\nasync function list() {\n  for await (const item of client.listContainers()) console.log(item.name);\n}\nlist();',
    ".NET": 'using Azure.Storage.Blobs;\nvar client = new BlobServiceClient(Environment.GetEnvironmentVariable("AZURE_STORAGE_CONNECTION_STRING"));\nawait foreach (var item in client.GetBlobContainersAsync()) Console.WriteLine(item.Name);'
  };
  for (const sample of Object.keys(samples)) options.append(el("option", sample));
  const example = el("pre", samples.Python);
  options.onchange = () => example.textContent = samples[options.value];
  content.append(row, code, el("p", t("Public development key. Use only with local test data.")),
    el("b", t("List containers")), el("p", t("Set AZURE_STORAGE_CONNECTION_STRING to the connection string above and install the Blob SDK.")), options, example);
}

function go(container = "", folder = "", prefix = "", marker = "") {
  navigate({container, folder, prefix, marker});
}
function goQueue(queue = "", prefix = "", marker = "") {
  navigate({service: "queue", queue, prefix, marker});
}
function goTable(table = "", partition = "", row = "", marker = "", prefix = "") {
  navigate({service: "table", table, partition, row, marker, prefix});
}
function goGrid(target = {}, marker = "") {
  navigate({service: "eventgrid", ...target, marker});
}
function goBus(target = {kind: "queue"}, marker = "") {
  navigate({service: "servicebus", ...target, marker});
}
function goCosmos(database = "", collection = "", sql = "", marker = "") {
  navigate({service: "cosmos", database, collection}, {sql, marker, paged: !!marker});
}
function navigate(params, state = {paged: !!params.marker}) {
  const query = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value) query.set(key, value);
  }
  history.pushState(state, "", "#" + query);
  refresh();
  if (document.activeElement !== $("#prefix")) $("h1").focus();
}
function menu(open) {
  $("#nav").classList.toggle("open", open);
  $("#menu").setAttribute("aria-expanded", open);
  if (open) ($("#nav [aria-current]") || $("#home")).focus();
}
function breadcrumb({container, folder, isQueue, queue, isTable, table}) {
  const nav = $("#crumbs");
  if (isQueue || isTable) {
    const home = isTable ? button(t("Tables"), () => goTable()) : button(t("Queues"), () => goQueue());
    nav.replaceChildren(button(config.account, () => go()), "›", home);
    if (queue || table) nav.append("›", el("span", queue || table));
    return;
  }
  nav.replaceChildren(button(config.account, () => go()), "›", button(t("Containers"), () => go()));
  if (!container) return;
  nav.append("›", button(container, () => go(container)));
  let path = "";
  for (const segment of folder.split("/").slice(0, -1)) {
    path += segment + "/";
    const target = path;
    nav.append("›", button(segment || "/", () => go(container, target)));
  }
}
function size(bytes) {
  if (bytes < 1024) return bytes + " B";
  return bytes < 1048576 ? (bytes / 1024).toFixed(1) + " KiB" : (bytes / 1048576).toFixed(2) + " MiB";
}
function modified(date) {
  return date ? new Date(date).toLocaleString(language) : "—";
}
function resourceRow({container, folder}, item, folders) {
  const row = el("tr");
  const name = item.name;
  const relative = name.slice(folder.length);
  const slash = relative.indexOf("/");
  const actions = el("div", null, "actions");
  const first = el("td");
  row.append(first);
  if (!container) {
    first.append(button(name, () => go(name), "box", "link"));
    row.append(el("td", modified(item.modified)), el("td", item.etag));
  } else if (slash >= 0 && slash < relative.length - 1) {
    const dir = relative.slice(0, slash + 1);
    if (folders.has(dir)) return;
    folders.add(dir);
    first.append(button(dir, () => go(container, folder + dir), "folder", "link"));
    row.append(el("td", t("Folder")), el("td", "—"), el("td", "—"), el("td"));
    return row;
  } else {
    first.append(button(relative || name, () => details(container, name), "file", "link"));
    row.append(el("td", item.type || t("Block blob")), el("td", size(item.size)), el("td", modified(item.modified)));
    actions.append(button(t("Download ") + name, () => download(container, name, item.etag), "download", "", true));
  }
  const endpoint = () => container ? api.url(config.blob, container, name) : api.url(config.blob, name);
  try { actions.append(copy(t("Copy URL ") + name, endpoint(), true)); } catch { /* Unaddressable URL. */ }
  actions.append(button(t("Delete ") + name, () => confirmDelete(container, name, item.etag), "trash", "", true));
  const cell = el("td");
  cell.append(actions);
  row.append(cell);
  return row;
}
async function refresh({keepDrafts = false} = {}) {
  menu(false);
  dialog.close();
  const params = new URLSearchParams(location.hash.slice(1));
  const grid = params.get("service") === "eventgrid" ? eventGrid.route(params) : null;
  const bus = params.get("service") === "servicebus" ? serviceBus.route(params) : null;
  const isCosmos = params.get("service") === "cosmos";
  const database = isCosmos ? params.get("database") || "" : "";
  const collection = database ? params.get("collection") || "" : "";
  const sql = collection ? history.state?.sql || "" : "";
  const isQueue = params.get("service") === "queue";
  const isTable = params.get("service") === "table";
  const table = isTable ? params.get("table") || "" : "";
  const partition = table ? params.get("partition") || "" : "";
  const row = table ? params.get("row") || "" : "";
  const queue = isQueue ? params.get("queue") || "" : "";
  const container = grid || bus || isCosmos || isQueue || isTable ? "" : params.get("container") || "";
  const folder = container ? params.get("folder") || "" : "";
  const prefix = queue || table ? "" : params.get("prefix") || "";
  const marker = isCosmos ? history.state?.marker || "" : queue ? "" : params.get("marker") || "";
  const current = view = {grid, bus, isCosmos, database, collection, sql, marker, container, folder, prefix, isQueue, queue, isTable, table, partition, row};
  const selected = grid ? $("#eventgrid-home") : bus ? $("#servicebus-home") : isCosmos ? $("#cosmos-home") : isTable ? $("#table-home") : isQueue ? $("#queue-home") : $("#home");
  const symbol = grid ? "eventgrid" : bus ? "servicebus" : isCosmos ? "cosmos" : isTable ? "tables" : isQueue ? "queues" : "box";
  const tree = $("#tree");
  if (tree.previousElementSibling !== selected) {
    tree.replaceChildren();
    selected.after(tree);
  }
  $("aside [aria-current]")?.removeAttribute("aria-current");
  selected.setAttribute("aria-current", "page");
  $(".title use").setAttribute("href", "#" + symbol);
  $("#filter").hidden = !!(grid || bus || isCosmos || queue || table);
  $("#grid-switch").hidden = $("#bus-send").hidden = $("#bus-switch").hidden = true;
  $("#query").hidden = true;
  $("#add").hidden = false;
  $("#prefix").placeholder = isTable ? t("Exact table name") : t("Filter by prefix");
  $("#prefix").setAttribute("aria-label", $("#prefix").placeholder);
  $("#keys").hidden = !table;
  if (!keepDrafts) {
    $("#partition").value = partition;
    $("#row").value = row;
    $("#prefix").value = prefix;
  }
  $("table").classList.toggle("eventgrid", !!grid);
  $("table").classList.toggle("entities", !!(table || collection));
  $("#receive").hidden = $("#clear").hidden = $("#peek-note").hidden = !queue;
  $("#clear").disabled = true;
  $("#prev").hidden = $("#next").hidden = !!queue;
  const status = $("#status");
  status.setAttribute("aria-busy", "true");
  status.textContent = t("Loading…");
  $("#empty").hidden = true;
  $("tbody").replaceChildren();
  $("thead").replaceChildren();
  $("#count").textContent = "";
  $("#prev").disabled = !marker;
  $("#next").disabled = true;
  $("#add").disabled = true;
  try {
    if (!config) {
      $("#account").textContent = t("Connecting…");
      const settings = await api.config();
      if (view !== current) return;
      config = settings;
      for (const key of ["cosmos", "servicebus", "eventgrid"]) {
        if (!config[key]) continue;
        $("#" + key + "-home").hidden = false;
        services.push(key);
      }
      $("#account").textContent = config.account;
      $("#connections").onclick = connections;
      for (const service of services) {
        const endpoint = button(serviceLabel(service), connections, "server");
        endpoint.append(el("span", ":" + new URL(config[service]).port));
        $("#endpoints").append(endpoint);
      }
    }
    if (grid || bus) {
      if (!(grid ? config.eventgrid : config.servicebus)) return go();
      const explorer = grid ? eventGrid : serviceBus;
      const open = grid ? goGrid : goBus;
      explorer.prepare(grid || bus, open);
      const {items, next, id, schema} = await explorer.page(grid || bus, marker);
      if (view !== current) return;
      if (marker && !items.length && !next) {
        params.delete("marker");
        history.replaceState({paged: false}, "", "#" + params);
        return refresh();
      }
      current.generation = id;
      current.schema = schema;
      const empty = explorer.grid(current, items, open, next, go);
      status.textContent = "";
      return pageControls(current, items.length, next, empty);
    }
    if (isCosmos) {
      if (!config.cosmos) return go();
      const { items, next } = await cosmos.load(current, goCosmos, keepDrafts);
      if (view !== current) return;
      if (!sql && marker && !items.length && !next) {
        history.replaceState({sql}, "", location.href);
        return refresh({keepDrafts});
      }
      const empty = cosmos.grid(current, items, goCosmos, next);
      $("#add").disabled = false;
      status.textContent = "";
      return pageControls(current, items.length, next, empty);
    }
    breadcrumb(current);
    $("h1").textContent = table || queue || folder || container || (isTable ? t("Tables") : isQueue ? t("Queues") : t("Containers"));
    document.title = $("h1").textContent + " | Azemu";
    const add = isTable ? (table ? t("Add entity") : t("Create table"))
      : isQueue ? (queue ? t("Send message") : t("Create queue")) : (container ? t("Upload") : t("Create container"));
    $("#add").replaceChildren(icon(container ? "upload" : "plus"), add);
    $("#add").disabled = !!table;
    const head = el("tr");
    const columns = isTable ? [t("Name"), t("Endpoint")] : isQueue
      ? (queue ? [t("Message"), t("Inserted"), t("Expires"), t("Dequeue count")] : [t("Name"), t("Endpoint")])
      : (container ? [t("Name"), t("Content type"), t("Size"), t("Last modified")] : [t("Name"), t("Last modified"), "ETag"]);
    for (const title of [...columns, t("Actions")]) head.append(el("th", title));
    if (!table) $("thead").replaceChildren(head);
    const {items, next, generation} = await listing(current, marker);
    if (view !== current) return;
    if (isTable && marker && !items.length) {
      params.delete("marker");
      history.replaceState({paged: false}, "", "#" + params);
      return refresh({keepDrafts});
    }
    current.generation = generation;
    if (table) $("#add").disabled = !generation;
    $("#clear").disabled = !generation;
    status.textContent = "";
    const active = table || queue || container;
    const open = isTable ? goTable : isQueue ? goQueue : go;
    const entry = name => button(name, () => open(name), symbol);
    if (!active) {
      tree.replaceChildren(...items.map(({name}) => entry(name)));
    } else if (!Array.from(tree.children).some(b => b.textContent === active)) {
      tree.replaceChildren(entry(active));
    }
    for (const b of tree.children) b.classList.toggle("current", b.textContent === active);
    const clipped = renderRows(current, items);
    pageControls(current, $("tbody").childElementCount, next, emptyState(current), clipped);
  } catch (e) {
    if (view === current) status.textContent = t("Could not load resources. ") + e.message + t(". Try Refresh.");
  } finally {
    if (view === current) status.setAttribute("aria-busy", "false");
  }
}
function pageControls(current, n, next, [title, help], clipped = false) {
  const {queue, marker, prefix, isCosmos, database, collection, sql} = current;
  $("#empty").hidden = !!n;
  $("#empty h2").textContent = title;
  $("#empty p").textContent = help;
  $("#count").textContent = queue || (current.bus && serviceBus.isPeek(current.bus)) ? n + t(" shown (peek)") :
    n + (n === 1 ? t(" item") : t(" items")) + (next || marker ? t(" on this page") : "");
  if (clipped) $("#count").append(t(" · Open an entity for all properties"));
  const page = cursor => current.grid ? goGrid(current.grid, cursor) : current.bus ? goBus(current.bus, cursor)
    : isCosmos ? goCosmos(database, collection, sql, cursor) : filter(prefix, cursor);
  $("#next").disabled = !next;
  $("#next").onclick = () => page(next);
  $("#prev").onclick = () => history.state?.paged ? history.back() : page();
}
function renderRows(current, items) {
  if (current.table) return tableView.grid(current.table, items);
  const folders = new Set();
  for (const item of items) {
    const row = current.isTable ? tableView.tableRow(item, config.table, goTable)
      : current.isQueue ? queueRow(current.queue, item) : resourceRow(current, item, folders);
    if (row) $("tbody").append(row);
  }
}
async function listing({queue, isQueue, container, folder, prefix, isTable, table, partition, row}, marker) {
  if (table) {
    try {
      return await tables.query(table, partition || (row ? "" : null), row || null, marker);
    } catch (error) {
      if (row && error.message.includes("ResourceNotFound")) {
        const {items} = await tables.list(table);
        return {items: [], generation: items[0]?.generation};
      }
      throw error;
    }
  }
  if (isTable) return tables.list(prefix, marker);
  if (queue) return queues.peek(queue);
  if (isQueue) return queues.list(prefix, marker);
  return api.list(container, folder + prefix, marker);
}
function filter(prefix, marker) {
  if (view.isTable) goTable(view.table, view.partition, view.row, marker, prefix);
  else if (view.isQueue) goQueue("", prefix, marker);
  else go(view.container, view.folder, prefix, marker);
}
function emptyState({queue, isQueue, prefix, container, table, isTable, partition, row}) {
  if (isTable && (prefix || partition || row)) return [t("No matches"), t("Check the exact keys or clear the filter.")];
  if (table) return [t("No entities yet"), t("Add an entity with a partition key and a row key.")];
  if (isTable) return [t("No tables yet"), t("Create a table to start storing entities locally.")];
  if (prefix) return [t("No matches"), t("Try a different prefix or clear the filter.")];
  if (queue) return [t("No visible messages"), t("Send a message or refresh after the visibility timeout.")];
  if (isQueue) return [t("No queues yet"), t("Create a queue to start sending messages locally.")];
  if (container) return [t("No blobs here"), t("Drop a file here or choose Upload to add a blob.")];
  return [t("No containers yet"), t("Create a container to start storing files locally.")];
}
function createResource() {
  const isQueue = view.isQueue;
  const finish = mutation(isQueue ? t("Create queue") : t("Create container"), t("Create"));
  const fields = el("div");
  const name = field(fields, isQueue ? t("Queue name") : t("Container name"));
  name.required = true;
  name.maxLength = 63;
  name.pattern = "(?!.*--)[a-z0-9][a-z0-9\\-]{1,61}[a-z0-9]";
  fields.append(el("small", t("3–63 lowercase letters, digits and single hyphens. Start and end with a letter or digit.")));
  finish(() => isQueue ? queues.create(name.value) : api.create(name.value), fields);
  name.focus();
}
function queueRow(queue, item) {
  const row = el("tr");
  const first = el("td");
  const last = el("td");
  row.append(first);
  if (!queue) {
    const name = item.name;
    const url = config.queue + "/" + name;
    first.append(button(name, () => goQueue(name), "queues", "link"));
    const actions = el("div", null, "actions");
    actions.append(copy(t("Copy URL ") + name, url, true),
      button(t("Delete ") + name, () => confirmQueueDelete(name, item.generation), "trash", "", true));
    last.append(actions);
    row.append(el("td", url), last);
    return row;
  }
  const open = button("", () => {
    panel(t("Message details"));
    content.append(messageInfo(item), el("pre", item.text), copy(t("Copy text"), item.text),
      el("p", t("Read-only peek. Receive the next available message to update or delete it.")));
  }, "queues", "link");
  const label = item.text.trim() ? item.text.slice(0, 100) : t("(Empty message)");
  open.append(el("span", label, "message"));
  first.className = "message-cell";
  first.append(open);
  last.append(copy(t("Copy message text"), item.text, true));
  row.append(el("td", modified(item.inserted)), el("td", modified(item.expires)), el("td", item.count), last);
  return row;
}
function messageInfo(item) {
  return pairs({
    [t("Message ID")]: item.id, [t("Inserted")]: modified(item.inserted), [t("Expires")]: modified(item.expires),
    [t("Dequeue count")]: item.count, [t("Next visible")]: item.nextVisible && modified(item.nextVisible)
  });
}
function confirmQueueDelete(name, generation, clear = false) {
  const finish = mutation(clear ? t("Clear messages") : t("Delete queue"), clear ? t("Clear") : t("Delete"), true);
  const warning = clear ? t("This deletes all messages, including invisible ones, but keeps the queue.")
    : t("This deletes the queue and all messages, including invisible ones.");
  finish(async () => {
    try {
      if (clear) await queues.clear(name, generation);
      else await queues.remove(name, generation);
    } catch (e) {
      if (e.status === 412) throw Error(t("The queue was recreated. Cancel and refresh before continuing."));
      throw e;
    }
  }, el("b", name), el("p", warning));
}
function seconds(parent, label, value, min = 0) {
  const input = field(parent, label + t(" (seconds)"), value);
  input.type = "number";
  input.required = true;
  input.min = min;
  input.max = 604800;
  return input;
}
function messageText(parent, value = "") {
  const label = el("label", t("Message text"));
  const input = el("textarea");
  input.value = value;
  input.placeholder = t("Plain text or JSON");
  label.append(input);
  parent.append(label);
  return input;
}
function sendMessage(name) {
  const finish = mutation(t("Send to ") + name, t("Send"));
  const fields = el("div", null, "fields");
  const text = messageText(fields);
  fields.append(el("small", t("Up to 64 KiB of UTF-8 text. Sent as entered, without Base64 encoding.")));
  const ttl = seconds(fields, t("Time to live"), 604800, 1);
  const delay = seconds(fields, t("Initial delay"), 0);
  finish(() => {
    if (delay.valueAsNumber >= ttl.valueAsNumber) throw Error(t("Initial delay must be shorter than time to live."));
    return queues.send(name, text.value, ttl.value, delay.value);
  }, fields);
  text.focus();
}
function receiveMessage(name) {
  const finish = mutation(t("Receive from ") + name, t("Receive message"));
  const fields = el("div");
  const timeout = seconds(fields, t("Visibility timeout"), 30, 1);
  const form = finish(async () => {
    const message = await queues.receive(name, timeout.value);
    if (!form.isConnected || !dialog.open) return;
    if (!message) throw Error(t("No messages are visible. Close and refresh to try again."));
    view.received = true;
    editMessage(name, message);
  }, el("p", t("This hides the next available message from other consumers and increments its dequeue count.")), fields);
}
function editMessage(name, message, updated = false) {
  const finish = mutation(t("Received message"), t("Update message"));
  const fields = el("div", null, "fields");
  if (updated) fields.append(el("p", t("Message updated."), "notice"));
  fields.append(messageInfo(message));
  const text = messageText(fields, message.text);
  const original = text.value;
  const delay = seconds(fields, t("Visibility timeout"), 0);
  fields.append(el("small", t("Use 0 to make it visible immediately after update. Closing does not delete it.")));
  const form = finish(async () => {
    const next = await queues.update(name, message, text.value === original ? undefined : text.value, delay.value);
    if (form.isConnected && dialog.open) editMessage(name, next, true);
  }, fields);
  form.append(button(t("Delete message"), () => {
    const confirm = mutation(t("Delete message"), t("Delete"), true, () => {
      panel(t("Received message"));
      content.append(form);
      text.focus();
    });
    confirm(() => queues.deleteMessage(name, message), el("b", message.id),
      el("p", t("This permanently deletes the received message.")), el("pre", message.text));
  }, "trash", "warning"));
}
function upload(file) {
  const {container, folder} = view;
  const finish = mutation(t("Upload to ") + container, t("Upload file"));
  const fields = el("div", null, "drop");
  const input = field(fields, t("Choose or drop one file"));
  input.type = "file";
  input.required = true;
  fields.append(el("small", t("Block blob, up to 8 MiB")));
  const path = el("div");
  const dir = field(path, t("Folder path"), folder);
  dir.placeholder = t("Optional, e.g. photos/2026");
  const replace = el("label", t("Overwrite an existing blob"), "pair");
  const check = el("input");
  check.type = "checkbox";
  replace.prepend(check);
  if (file) {
    const transfer = new DataTransfer();
    transfer.items.add(file);
    input.files = transfer.files;
  }
  finish(async () => {
    const selected = input.files[0];
    const prefix = dir.value && !dir.value.endsWith("/") ? dir.value + "/" : dir.value;
    try {
      await api.upload(container, prefix + selected.name, selected, check.checked);
    } catch (e) {
      if (e.status === 409 || e.status === 412) throw Error(t("Blob already exists. Choose overwrite to replace it."));
      throw e;
    }
  }, fields, path, replace);
}
function confirmDelete(container, name, etag) {
  const finish = mutation(container ? t("Delete blob") : t("Delete container"), t("Delete"), true);
  const target = container ? container + "/" + name : name;
  const warning = container ? t("This permanently deletes the blob.") : t("This permanently deletes the container and all of its blobs.");
  finish(async () => {
    if (!container) return api.remove(name);
    try {
      await api.remove(container, name, etag);
    } catch (e) {
      if (e.status === 412) throw Error(t("The blob changed. Cancel and refresh before deleting it."));
      throw e;
    }
  }, el("b", target), el("p", warning));
}
async function download(container, name, etag) {
  try {
    const bytes = await api.read(container, name, etag);
    const anchor = el("a");
    anchor.download = name.split("/").pop() || "blob";
    anchor.href = URL.createObjectURL(new Blob([bytes], {type: "application/octet-stream"}));
    anchor.click();
    setTimeout(() => URL.revokeObjectURL(anchor.href), 10000);
  } catch (e) {
    $(dialog.open ? "#error" : "#status").textContent = e.message;
  }
}
async function details(container, name) {
  panel(name);
  const preview = el("div", t("Loading…"));
  content.append(preview);
  try {
    const info = await api.properties(container, name);
    if (!preview.isConnected) return;
    const controls = el("div", null, "pair");
    controls.append(button(t("Download"), () => download(container, name, info.etag), "download", "primary"),
      copy(t("Copy URL"), api.url(config.blob, container, name)));
    content.replaceChildren(controls, pairs({
      [t("Size")]: size(info.size), [t("Type")]: info.type, [t("Last modified")]: modified(info.modified),
      "ETag": info.etag, [t("Encoding")]: info.encoding, [t("Language")]: info.language,
      "MD5": info.md5, [t("Disposition")]: info.disposition, [t("Cache control")]: info.cache
    }), el("b", t("Preview")), preview);
    const mime = info.type?.split(";")[0].toLowerCase() || "";
    const image = ["image/jpeg", "image/png", "image/webp", "image/gif"].includes(mime);
    const text = mime.startsWith("text/") || mime === "application/json" || /\.(json|txt|csv|md)$/i.test(name);
    if (info.encoding || (!text && !image) || info.size > (image ? 2097152 : 262144)) {
      preview.textContent = t("Preview unavailable for this file type or size. Download to inspect it.");
      return;
    }
    const bytes = await api.read(container, name, info.etag);
    if (!preview.isConnected) return;
    if (image) {
      const img = el("img");
      img.alt = name;
      img.src = URL.createObjectURL(bytes);
      img.onload = img.onerror = () => URL.revokeObjectURL(img.src);
      preview.replaceChildren(img);
    } else {
      preview.replaceChildren(el("pre", await bytes.text()));
    }
  } catch (e) {
    preview.textContent = e.message;
  }
}
$("#menu").onclick = () => menu(!$("#nav").classList.contains("open"));
$("#nav").onkeydown = event => {
  if (event.key === "Escape" && $("#nav").classList.contains("open")) {
    menu(false);
    $("#menu").focus();
  }
};
$("#nav").onfocusout = event => {
  const next = event.relatedTarget;
  if (next && next !== $("#menu") && !$("#nav").contains(next)) menu(false);
};
$("#close").onclick = () => dialog.close();
dialog.oncancel = event => {
  if ($("#close").disabled) event.preventDefault();
};
dialog.onclose = () => {
  if (dialog.open) return;
  content.replaceChildren();
  if (view.received) refresh();
};
$("#home").onclick = () => go();
$("#queue-home").onclick = () => goQueue();
$("#eventgrid-home").onclick = () => goGrid();
$("#servicebus-home").onclick = () => goBus();
$("#cosmos-home").onclick = () => goCosmos();
$("#table-home").onclick = () => goTable();
$("#keys").onsubmit = event => {
  event.preventDefault();
  goTable(view.table, $("#partition").value, $("#row").value);
};
$("#reset-keys").onclick = () => goTable(view.table);
dialog.addEventListener("saved", async () => {
  if (view.grid && view.marker) return goGrid(view.grid);
  if (!view.grid && !view.bus && !view.isCosmos && !view.isQueue && !view.isTable) return go(view.container, view.folder);
  const row = document.activeElement.closest("tbody tr")?.sectionRowIndex;
  const pending = refresh();
  const current = view;
  await pending;
  if (view !== current || document.activeElement !== document.body || dialog.open) return;
  const link = $("tbody").rows[row]?.querySelector(".link");
  (link || $("#add:enabled:not([hidden])") || $("#refresh")).focus();
});
$("#refresh").onclick = refresh;
$("#add").onclick = () => {
  if (view.grid) eventGrid.add(view);
  else if (view.bus) serviceBus.add(view);
  else if (view.isCosmos) cosmos.add(view);
  else if (view.table) tableView.editor(view.table, null, view);
  else if (view.isTable) tableView.create();
  else if (view.container) upload();
  else if (view.queue) sendMessage(view.queue);
  else createResource();
};
$("#receive").onclick = () => receiveMessage(view.queue);
$("#clear").onclick = () => confirmQueueDelete(view.queue, view.generation, true);
$("#filter").onsubmit = event => {
  event.preventDefault();
  filter($("#prefix").value);
};
$("#prefix").oninput = event => {
  if (!event.target.value && view.prefix) filter("");
};
document.ondragover = event => {
  event.preventDefault();
  if (view.container && !dialog.open) $("main").classList.add("drag");
};
document.ondragleave = event => {
  if (!event.relatedTarget) $("main").classList.remove("drag");
};
document.ondrop = event => {
  event.preventDefault();
  $("main").classList.remove("drag");
  if (!view.container || !event.dataTransfer.files.length) return;
  if (event.dataTransfer.files.length !== 1) {
    $(dialog.open ? "#error" : "#status").textContent = t("Drop one file at a time.");
    return;
  }
  if (!dialog.open) upload(event.dataTransfer.files[0]);
  else if ($("input[type=file]")) $("input[type=file]").files = event.dataTransfer.files;
};
initPreferences(() => refresh({keepDrafts: true}));
window.onpopstate = refresh;
refresh();
