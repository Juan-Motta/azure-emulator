import { failure, request } from "./api.js";
import { translator } from "./i18n.js";

const t = translator({
  "Invalid {type} value": "Valor de tipo {type} no válido",
  "Invalid or duplicate property name: ": "Nombre de propiedad no válido o duplicado: "
});

const adapter = "/api/table/";
const json = { "Content-Type": "application/json" };

function table(name) {
  if (typeof name !== "string" || !/^[a-z][a-z0-9]{2,62}$/i.test(name) || /^tables$/i.test(name)) {
    throw failure(400, "InvalidResourceName");
  }
  return name;
}

function literal(key) {
  if (typeof key !== "string" || /[/\\#?\p{Cc}]/u.test(key) || new TextEncoder().encode(key).length > 1024) {
    throw failure(400, "InvalidEntityKey");
  }
  return "'" + encodeURIComponent(key.replaceAll("'", "''")) + "'";
}

function point(name, pk, rk) {
  return adapter + table(name) + "(PartitionKey=" + literal(pk) + ",RowKey=" + literal(rk) + ")";
}

export async function list(filter = "", marker = "") {
  let path = adapter + "Tables?$top=50";
  if (filter) path += "&$filter=TableName%20eq%20" + literal(filter);
  if (marker) path += "&NextTableName=" + encodeURIComponent(marker);
  const response = await request(path);
  const { value } = await response.json();
  return {
    items: value.map(row => ({ name: row.TableName, generation: row.AzemuGeneration })),
    next: response.headers.get("x-ms-continuation-nexttablename") ?? "",
  };
}

export async function create(name) {
  await request(adapter + "Tables", "POST", json, JSON.stringify({ TableName: table(name) }));
}

const generationHeader = "X-Azemu-Table-Generation";

function tableCondition(generation) {
  if (typeof generation !== "string" || !generation.trim() || generation.trim() === "*") {
    throw failure(400, "MissingTableGeneration");
  }
  return { [generationHeader]: generation };
}

export async function remove(name, generation) {
  await request(adapter + "Tables('" + table(name) + "')", "DELETE", tableCondition(generation));
}

export async function query(name, partition = null, row = null, marker = "") {
  if (row !== null) {
    const response = await request(point(name, partition, row));
    return { items: [await response.json()], next: "", generation: response.headers.get(generationHeader) };
  }
  let path = adapter + table(name) + "()?$top=32";
  if (partition !== null) path += "&$filter=PartitionKey%20eq%20" + literal(partition);
  if (marker) {
    const [pk, rk] = JSON.parse(marker);
    path += "&NextPartitionKey=" + encodeURIComponent(pk) + "&NextRowKey=" + encodeURIComponent(rk);
  }
  const response = await request(path);
  const pk = response.headers.get("x-ms-continuation-nextpartitionkey");
  const rk = response.headers.get("x-ms-continuation-nextrowkey");
  return {
    items: (await response.json()).value,
    next: pk && rk ? JSON.stringify([pk, rk]) : "",
    generation: response.headers.get(generationHeader),
  };
}

export async function insert(name, entity, generation) {
  await request(adapter + table(name), "POST", { ...json, ...tableCondition(generation) }, JSON.stringify(entity));
}

function condition(etag) {
  if (typeof etag !== "string" || !etag.trim() || etag.trim() === "*") throw failure(400, "MissingEntityETag");
  return { "If-Match": etag };
}

export async function replace(name, entity, etag) {
  const path = point(name, entity.PartitionKey, entity.RowKey);
  await request(path, "PUT", { ...json, ...condition(etag) }, JSON.stringify(entity));
}

export async function deleteEntity(name, entity, etag) {
  const path = point(name, entity.PartitionKey, entity.RowKey);
  await request(path, "DELETE", condition(etag));
}

export const types = ["String", "Boolean", "Int32", "Int64", "Double", "DateTime", "Guid", "Binary"];

function custom(name) {
  return !["PartitionKey", "RowKey", "Timestamp"].includes(name) && !name.startsWith("odata.") && !name.includes("@");
}

function inferred(value) {
  if (typeof value === "boolean") return "Boolean";
  if (typeof value !== "number") return "String";
  return Number.isInteger(value) && value >= -2147483648 && value <= 2147483647 ? "Int32" : "Double";
}

export function properties(entity) {
  return Object.keys(entity).filter(custom).map(name => ({
    name,
    type: entity[name + "@odata.type"]?.replace(/^Edm\./, "") ?? inferred(entity[name]),
    value: String(entity[name]),
  }));
}

function scalar(type, value) {
  if (typeof value !== "string" || !types.includes(type)) throw failure(400, "InvalidValueType");
  switch (type) {
    case "Boolean":
      if (value === "true" || value === "false") return value === "true";
      break;
    case "Int32":
    case "Int64": {
      if (!/^[+-]?\d+$/.test(value)) break;
      const integer = BigInt(value);
      if (type === "Int32") {
        if (BigInt.asIntN(32, integer) === integer) return Number(integer);
      } else if (BigInt.asIntN(64, integer) === integer) return value;
      break;
    }
    case "Double":
      if (["Infinity", "-Infinity", "NaN"].includes(value)) return value;
      if (/^[+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?$/i.test(value) && Number.isFinite(Number(value))) {
        return Number(value);
      }
      break;
    default:
      return value;
  }
  throw failure(400, t("Invalid {type} value").replace("{type}", type));
}

export function entity(pk, rk, fields) {
  literal(pk);
  literal(rk);
  const data = Object.create(null);
  data.PartitionKey = pk;
  data.RowKey = rk;
  for (const { name, type, value } of fields) {
    if (!name || name.length > 255 || !custom(name) || Object.hasOwn(data, name)) {
      throw failure(400, t("Invalid or duplicate property name: ") + name);
    }
    data[name] = scalar(type, value);
    if (!["String", "Boolean", "Int32"].includes(type)) data[name + "@odata.type"] = "Edm." + type;
  }
  return data;
}
