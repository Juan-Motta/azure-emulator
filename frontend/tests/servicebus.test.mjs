import assert from "node:assert/strict";
import test from "node:test";

// The shared dialog module captures these elements at import time.
globalThis.document = { querySelector: () => null };
const bus = await import("../servicebus.js");
delete globalThis.document;

function mock(t, status = 200) {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, options) => {
    assert.equal(options.headers["X-Azemu-Portal"], "1");
    const url = new URL(path, "http://localhost");
    assert.equal(url.pathname, "/api/servicebus");
    calls.push([options.method, Object.fromEntries(url.searchParams), options.body]);
    return new Response('{"items":[],"next":"abc","id":"42"}', { status });
  });
  return calls;
}

test("page through a subscription's dead letters without receiving them", async t => {
  const calls = mock(t);
  const target = {kind: "topic", name: "a/b", subscription: "blue", dlq: "1"};
  assert.deepEqual(await bus.page(target, "x+y"), {items: [], next: "abc", id: "42"});
  assert.deepEqual(calls, [["GET", {...target, marker: "x+y"}, undefined]]);
});

test("create and delete use the parent and child generations respectively", async t => {
  const calls = mock(t);
  const topic = {kind: "topic", name: "updates"};
  const sub = {...topic, subscription: "team"};
  await bus.change("PUT", topic);
  await bus.change("PUT", sub, "parent");
  await bus.change("DELETE", sub, "child");
  assert.deepEqual(calls, [
    ["PUT", topic, undefined],
    ["PUT", {...sub, id: "parent"}, undefined],
    ["DELETE", {...sub, id: "child"}, undefined],
  ]);
});

test("send raw UTF-8 once and report stale resources without retrying", async t => {
  const calls = mock(t, 412);
  const target = {kind: "queue", name: "jobs"};
  const text = " <b>☕</b>\n";
  await assert.rejects(bus.change("POST", target, "original", text), /412.*refresh/i);
  assert.deepEqual(calls, [["POST", {...target, id: "original"}, text]]);
});

test("guard generation and count bytes rather than characters before sending", async t => {
  const calls = mock(t);
  const target = {kind: "queue", name: "jobs"};
  await assert.rejects(bus.change("DELETE", target), /refresh/i);
  await assert.rejects(bus.change("POST", target, "1", "é".repeat(32769)), /64 KiB/);
  assert.deepEqual(calls, []);
});
