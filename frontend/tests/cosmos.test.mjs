import test from "node:test";
import assert from "node:assert/strict";
import * as cosmos from "../cosmos.js";

const docs = { database: "My db", collection: "Jobs", path: "/team/key", parentRid: "original-container" };
const item = { id: "a+b", team: { key: "☕" }, _etag: '"version"' };

function requests(t, body = {}) {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, options) => {
    const headers = new Headers(options.headers);
    assert.equal(headers.get("X-Azemu-Portal"), "1");
    calls.push({ path, method: options.method, headers, data: options.body && JSON.parse(options.body) });
    return Response.json(body, { headers: { "x-ms-continuation": "next" } });
  });
  return calls;
}

test("resource feeds use the portal, explicit partition paths and conditional deletes", async t => {
  const calls = requests(t, { _rid: "", Databases: [{ id: "Store" }] });
  assert.deepEqual(await cosmos.page({}), { items: [{ id: "Store" }], next: "next", parentRid: "" });
  await cosmos.create({}, "Store");
  await cosmos.create({ database: "Store", parentRid: "original-db" }, "Jobs", "/team/key");
  await cosmos.remove({ database: "Store" }, { id: "Jobs", _etag: '"old"' });
  assert.deepEqual(calls.map(x => [x.method, x.path]), [
    ["GET", "/api/cosmos/dbs"], ["POST", "/api/cosmos/dbs"],
    ["POST", "/api/cosmos/dbs/Store/colls"], ["DELETE", "/api/cosmos/dbs/Store/colls/Jobs"],
  ]);
  assert.equal(calls[2].headers.get("X-Azemu-Parent-Rid"), "original-db");
  assert.deepEqual(calls[2].data.partitionKey, { paths: ["/team/key"], kind: "Hash" });
  assert.equal(calls[3].headers.get("If-Match"), '"old"');
});

test("SQL posts a cross-partition query with an opaque continuation", async t => {
  const calls = requests(t, { _rid: docs.parentRid, Documents: [null, "abc"] });
  const sql = "SELECT VALUE c.code FROM c";
  assert.deepEqual(await cosmos.page({ ...docs, sql }, "cursor"), {
    items: [null, "abc"], next: "next", parentRid: docs.parentRid,
  });
  const [call] = calls;
  assert.equal(call.path, "/api/cosmos/dbs/My%20db/colls/Jobs/docs");
  assert.equal(call.method, "POST");
  assert.equal(call.data.query, sql);
  assert.equal(call.headers.get("x-ms-documentdb-query-enablecrosspartition"), "true");
  assert.equal(call.headers.get("x-ms-continuation"), "cursor");
});

test("document writes preserve nested partition types and use ASCII headers", async t => {
  const calls = requests(t);
  for (const key of ["☕", "1", 1, false, null, undefined]) {
    await cosmos.save(docs, JSON.stringify({ id: "example", team: { key } }));
    assert.equal(calls.at(-1).headers.get("X-Azemu-Parent-Rid"), "original-container");
    const value = calls.at(-1).headers.get("x-ms-documentdb-partitionkey");
    assert.match(value, /^[\x20-\x7e]+$/);
    assert.deepEqual(JSON.parse(value), [key === undefined ? {} : key]);
  }
  await cosmos.save(docs, JSON.stringify({ id: item.id, team: item.team }), item);
  await cosmos.remove(docs, item);
  for (const call of calls.slice(-2)) {
    assert.equal(call.path, "/api/cosmos/dbs/My%20db/colls/Jobs/docs/a%2Bb");
    assert.equal(call.headers.get("If-Match"), item._etag);
    assert.deepEqual(JSON.parse(call.headers.get("x-ms-documentdb-partitionkey")), ["☕"]);
  }
});

test("unsafe names, stale identity, unsafe integers and query projections cannot mutate", async t => {
  const calls = requests(t);
  for (const id of ["..", ".", "a/b"]) await assert.rejects(cosmos.remove(docs, { ...item, id }));
  await assert.rejects(cosmos.remove(docs, { ...item, _etag: "*" }));
  await assert.rejects(cosmos.save(docs, '{"id":"a+b","team":{"key":42}}', item));
  await assert.rejects(cosmos.save(docs, '{"id":"new","a":[9007199254740993]}'));
  await assert.rejects(cosmos.remove({ ...docs, sql: "SELECT c.id FROM c" }, item));
  assert.equal(calls.length, 0);
});

test("SQL scalars and nested numbers keep their exact JSON when copied", async t => {
  const raw = '[9007199254740993,{"n":18446744073709551615}]';
  t.mock.method(globalThis, "fetch", async () => new Response('{"Documents":' + raw + '}'));
  const {items} = await cosmos.page({...docs, sql: "SELECT VALUE c.data FROM c"});
  assert.equal(JSON.stringify(items), raw);
  const rawJSON = JSON.rawJSON;
  try {
    JSON.rawJSON = undefined;
    await assert.rejects(cosmos.page(docs), /cannot display large numbers exactly/);
  } finally {
    JSON.rawJSON = rawJSON;
  }
});

test("deep documents stay compact and editor whitespace does not count toward the request limit", async t => {
  let data = Array(32000).fill(0);
  for (let i = 0; i < 40; i++) data = [data];
  const doc = {id:"deep", data};
  const compact = JSON.stringify(doc);
  const pretty = JSON.stringify(doc, null, 2);
  assert.ok(pretty.length > 2 * 1024 * 1024);
  t.mock.method(globalThis, "fetch", async (_, options) => {
    assert.equal(options.body.length, compact.length);
    return new Response();
  });
  await cosmos.save(docs, pretty);
  assert.equal(cosmos.formatJSON(doc), compact);
});

test("creation uses the parent identity returned with the original feed", async t => {
  const calls = requests(t, { _rid: "original", DocumentCollections: [], Documents: [] });
  const database = { database: "Store" };
  const collections = await cosmos.page(database);
  const documents = await cosmos.page(docs);
  await cosmos.create({ ...database, parentRid: collections.parentRid }, "Jobs", "/team/key");
  await cosmos.save({ ...docs, parentRid: documents.parentRid }, '{"id":"new"}');
  assert.equal(calls.length, 4);
  for (const call of calls.slice(2)) assert.equal(call.headers.get("X-Azemu-Parent-Rid"), "original");
});
