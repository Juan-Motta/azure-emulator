import assert from "node:assert/strict";
import test from "node:test";
import * as table from "../table.js";

function requests(t, response = () => new Response(null, { status: 204 })) {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, options) => {
    const url = new URL(path, "http://localhost");
    const headers = new Headers(options.headers);
    assert.equal(headers.get("X-Azemu-Portal"), "1");
    calls.push({
      path: decodeURIComponent(url.pathname), params: Object.fromEntries(url.searchParams),
      method: options.method, headers, body: options.body && JSON.parse(options.body),
    });
    return response();
  });
  return calls;
}

test("table pages expose opaque generations required for deletion", async t => {
  const calls = requests(t, () => Response.json({
    value: [{ TableName: "Orders", AzemuGeneration: "42" }],
  }, { headers: { "x-ms-continuation-nexttablename": "vnext" } }));
  await table.create("Orders");
  const page = await table.list("Orders", "vprev");
  assert.deepEqual(page, { items: [{ name: "Orders", generation: "42" }], next: "vnext" });
  await assert.rejects(table.remove("Orders"), { status: 400 });
  await table.remove("Orders", "42");
  assert.deepEqual(calls[0].body, { TableName: "Orders" });
  assert.deepEqual(calls[1].params, { $top: "50", $filter: "TableName eq 'Orders'", NextTableName: "vprev" });
  assert.equal(calls[2].path, "/api/table/Tables('Orders')");
  assert.equal(calls[2].headers.get("X-Azemu-Table-Generation"), "42");
  assert.deepEqual(calls.map(c => c.method), ["POST", "GET", "DELETE"]);
});

test("query keeps both opaque continuation tokens and separates empty partition from no filter", async t => {
  const calls = requests(t, () => Response.json({ value: [] }, { headers: {
    "x-ms-continuation-nextpartitionkey": "a+b&c", "x-ms-continuation-nextrowkey": "d=e",
  } }));
  await table.query("Orders");
  const { next } = await table.query("Orders", "");
  assert.equal(typeof next, "string");
  await table.query("Orders", "", null, next);
  assert.deepEqual(calls[0].params, { $top: "32" });
  assert.deepEqual(calls[2].params, {
    $top: "32", $filter: "PartitionKey eq ''", NextPartitionKey: "a+b&c", NextRowKey: "d=e",
  });
});

test("point lookup, replace and delete share escaped keys and enforce specific ETags", async t => {
  const item = { PartitionKey: "it's +☕%20", RowKey: "" };
  const key = "X-Azemu-Table-Generation";
  const calls = requests(t, () => Response.json(item, { headers: { [key]: "42" } }));
  await assert.rejects(table.insert("Orders", item), { status: 400 });
  await table.insert("Orders", item, "42");
  assert.equal(calls[0].headers.get(key), "42");
  assert.deepEqual(await table.query("Orders", item.PartitionKey, ""), {
    items: [item], next: "", generation: "42"
  });
  for (const method of [table.replace, table.deleteEntity]) {
    for (const invalid of [undefined, "", "*", " * "]) {
      await assert.rejects(method("Orders", item, invalid), { status: 400 });
    }
    await method("Orders", item, 'W/"v"');
  }
  assert.deepEqual(calls.map(c => c.method), ["POST", "GET", "PUT", "DELETE"]);
  assert.deepEqual(calls[0].body, item);
  assert.deepEqual(calls[2].body, item);
  for (const call of calls.slice(1)) {
    assert.equal(call.path, "/api/table/Orders(PartitionKey='it''s +☕%20',RowKey='')");
    if (call.method !== "GET") assert.equal(call.headers.get("If-Match"), 'W/"v"');
  }
});

test("invalid paths never reach fetch", async t => {
  const calls = requests(t);
  await assert.rejects(table.query(".."), { status: 400 });
  await assert.rejects(table.query("Tables"), { status: 400 });
  await assert.rejects(table.query("Orders", "bad/key", ""), { status: 400 });
  await assert.rejects(table.query("Orders", null, "row"), { status: 400 });
  assert.equal(calls.length, 0);
});

test("typed editor round trip preserves exact Int64, empty strings and unusual property names", () => {
  const fields = [
    { name: "__proto__", type: "String", value: "" },
    { name: "Count", type: "Int64", value: "9223372036854775807" },
    { name: "N", type: "Double", value: "2" },
    { name: "Active", type: "Boolean", value: "false" },
    { name: "Index", type: "Int32", value: "0" },
    { name: "Data", type: "Binary", value: "AA==" },
    { name: "At", type: "DateTime", value: "2020-01-01T00:00:00Z" },
    { name: "Id", type: "Guid", value: "11111111-2222-3333-4444-555555555555" },
  ];
  const value = table.entity("", "", fields);
  assert.equal(value.Count, fields[1].value);
  assert.equal(value["Count@odata.type"], "Edm.Int64");
  assert.equal(value.N, 2);
  assert.equal(value.Active, false);
  assert.equal(value.Index, 0);
  assert.deepEqual(table.properties({ ...value, "odata.etag": "tag", Timestamp: "now" }), fields);
});

test("invalid and ambiguous field input cannot silently overwrite data", () => {
  const field = { name: "A", type: "String", value: "" };
  for (const name of ["A", "", "PartitionKey", "RowKey", "Timestamp", "odata.etag", "B@odata.type"]) {
    assert.throws(() => table.entity("p", "r", [field, { ...field, name }]), { status: 400 });
  }
  for (const [type, value] of [["Int32", ""], ["Int32", "0x10"], ["Int32", "2147483648"],
    ["Int64", "9223372036854775808"], ["Double", " "], ["Double", "1e999"], ["Boolean", "no"]]) {
    assert.throws(() => table.entity("p", "r", [{ name: "N", type, value }]), { status: 400 });
  }
});
