import * as tables from "./table.js";
import { el, button, mutation, field, copy } from "./ui.js";
import { translator } from "./i18n.js";

const t = translator({
  "Create table": "Crear tabla",
  "Create": "Crear",
  "Table name": "Nombre de la tabla",
  "3–63 letters and digits, starting with a letter. Tables is reserved.": "Entre 3 y 63 letras y dígitos. Debe empezar por una letra. El nombre Tables está reservado.",
  "This resource changed or was deleted. Cancel and refresh before trying again.": "El recurso cambió o se eliminó. Cancela y actualiza la vista antes de volver a intentarlo.",
  "Copy URL ": "Copiar URL de ",
  "Delete ": "Eliminar ",
  "Delete table": "Eliminar tabla",
  "Delete": "Eliminar",
  "This permanently deletes the table and all of its entities.": "Se eliminarán permanentemente la tabla y todas sus entidades.",
  "Actions": "Acciones",
  "(empty)": "(vacío)",
  "Edit entity": "Editar entidad",
  "Delete entity": "Eliminar entidad",
  "Permanently delete this entity from ": "¿Eliminar permanentemente esta entidad de ",
  "Property name": "Nombre de la propiedad",
  "Property type": "Tipo de propiedad",
  "Property value": "Valor de la propiedad",
  "true or false": "true o false",
  "64-bit integer": "Entero de 64 bits",
  "Value": "Valor",
  "Remove property": "Quitar propiedad",
  "Add entity": "Agregar entidad",
  "Save changes": "Guardar cambios",
  "Insert": "Insertar",
  "Properties": "Propiedades",
  "Add property": "Agregar propiedad",
  "View JSON": "Ver JSON",
  "Copy JSON": "Copiar JSON"
});

export function create() {
  const finish = mutation(t("Create table"), t("Create"));
  const fields = el("div");
  const name = field(fields, t("Table name"));
  name.required = true;
  name.pattern = "[A-Za-z][A-Za-z0-9]{2,62}";
  name.maxLength = 63;
  fields.append(el("small", t("3–63 letters and digits, starting with a letter. Tables is reserved.")));
  finish(() => tables.create(name.value), fields);
  name.focus();
}

async function conditional(action) {
  try {
    await action();
  } catch (e) {
    if (e.status === 412 || e.status === 404) {
      throw Error(t("This resource changed or was deleted. Cancel and refresh before trying again."));
    }
    throw e;
  }
}

export function tableRow(item, endpoint, open) {
  const row = el("tr");
  const first = el("td");
  const last = el("td");
  const url = endpoint + "/" + item.name;
  first.append(button(item.name, () => open(item.name), "tables", "link"));
  const actions = el("div", null, "actions");
  actions.append(copy(t("Copy URL ") + item.name, url, true), button(t("Delete ") + item.name, () => {
    const finish = mutation(t("Delete table"), t("Delete"), true);
    finish(() => conditional(() => tables.remove(item.name, item.generation)),
      el("b", item.name), el("p", t("This permanently deletes the table and all of its entities.")));
  }, "trash", "", true));
  last.append(actions);
  row.append(first, el("td", url), last);
  return row;
}

// Keep the grid bounded even when rows have unrelated schemas.
export function grid(table, items) {
  const names = new Set();
  for (const item of items) {
    for (const property of tables.properties(item)) names.add(property.name);
  }
  const columns = [...names].slice(0, 8);
  const head = el("tr");
  for (const title of ["PartitionKey", "RowKey", ...columns, "Timestamp", t("Actions")]) {
    head.append(el("th", title));
  }
  document.querySelector("thead").replaceChildren(head);
  const body = document.querySelector("tbody");
  for (const item of items) {
    const row = el("tr");
    const key = el("td");
    key.append(button(item.RowKey || t("(empty)"), () => editor(table, item), null, "link"));
    row.append(el("td", item.PartitionKey || t("(empty)")), key);
    for (const name of columns) {
      const value = Object.hasOwn(item, name) ? String(item[name]) : "—";
      row.append(el("td", value.length > 160 ? value.slice(0, 160) + "…" : value));
    }
    const actions = el("div", null, "actions");
    actions.append(button(t("Edit entity"), () => editor(table, item), "edit", "", true),
      button(t("Delete entity"), () => deleteEntity(table, item), "trash", "", true));
    const last = el("td");
    last.append(actions);
    row.append(el("td", item.Timestamp), last);
    body.append(row);
  }
  return names.size > columns.length;
}

function deleteEntity(table, item) {
  const finish = mutation(t("Delete entity"), t("Delete"), true);
  const keys = JSON.stringify({PartitionKey: item.PartitionKey, RowKey: item.RowKey}, null, 2);
  finish(() => conditional(() => tables.deleteEntity(table, item, item["odata.etag"])),
    el("p", t("Permanently delete this entity from ") + table + "?"), el("pre", keys));
}

function propertyRow(property = {name: "", type: "String", value: ""}) {
  const row = el("div", null, "property");
  const name = el("input");
  name.setAttribute("aria-label", t("Property name"));
  name.placeholder = t("Property name");
  name.value = property.name;
  name.required = true;
  const type = el("select");
  type.setAttribute("aria-label", t("Property type"));
  for (const kind of tables.types) type.append(el("option", kind));
  type.value = property.type;
  const value = el("textarea");
  value.setAttribute("aria-label", t("Property value"));
  value.rows = 1;
  value.value = property.value;
  const initial = value.value;
  // Preserve original line endings on untouched text.
  row.read = () => ({
    name: name.value, type: type.value, value: value.value === initial ? property.value : value.value
  });
  const hints = { Binary: "Base64", DateTime: "2026-01-02T12:00:00Z", Boolean: t("true or false"),
    Guid: "00000000-0000-0000-0000-000000000000", Int64: t("64-bit integer") };
  type.onchange = () => value.placeholder = hints[type.value] || t("Value");
  type.onchange();
  row.append(name, type, button(t("Remove property"), () => row.remove(), "trash", "", true), value);
  return row;
}

export function editor(table, item, {partition, row, generation} = {}) {
  const finish = mutation(item ? t("Edit entity") : t("Add entity"), item ? t("Save changes") : t("Insert"));
  const keys = el("div", null, "entity-keys");
  const pk = field(keys, "PartitionKey", item?.PartitionKey ?? partition);
  const rk = field(keys, "RowKey", item?.RowKey ?? row);
  pk.readOnly = rk.readOnly = !!item;
  const rows = el("div", null, "property-list");
  const heading = el("div", null, "property-heading");
  heading.append(el("strong", t("Properties")), button(t("Add property"), () => {
    const entry = propertyRow();
    rows.append(entry);
    entry.querySelector("input").focus();
  }, "plus"));
  const fields = [keys];
  if (item) {
    for (const property of tables.properties(item)) rows.append(propertyRow(property));
    const json = el("details");
    json.append(el("summary", t("View JSON")));
    json.ontoggle = () => {
      if (json.open && !json.querySelector("pre")) {
        const raw = JSON.stringify(item, null, 2);
        json.append(el("pre", raw), copy(t("Copy JSON"), raw));
      }
    };
    fields.push(json);
  }
  finish(() => {
    const data = tables.entity(pk.value, rk.value, Array.from(rows.children, entry => entry.read()));
    if (item) return conditional(() => tables.replace(table, data, item["odata.etag"]));
    return conditional(() => tables.insert(table, data, generation));
  }, ...fields, heading, rows);
  if (!item) (pk.value ? rk : pk).focus();
}
