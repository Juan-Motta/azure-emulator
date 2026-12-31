import assert from "node:assert/strict";
import test from "node:test";

globalThis.document = { querySelector: () => null };
const grid = await import("../eventgrid.js");
delete globalThis.document;

function mock(t, text, status = 200) {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, options) => {
    assert.equal(options.headers["X-Azemu-Portal"], "1");
    const url = new URL(path, "http://localhost");
    assert.equal(url.pathname, "/api/eventgrid");
    calls.push([options.method, Object.fromEntries(url.searchParams), options.headers["Content-Type"], options.body]);
    return new Response(text, {status});
  });
  return calls;
}

test("only topic and subscriptions from the route enter paged requests", async t => {
  const calls = mock(t, '{"items":[],"next":"abc"}');
  const route = grid.route(new URLSearchParams("topic=A-B&subscriptions=1&sequence=7"));
  assert.deepEqual(await grid.page(route, "x+y"), {items: [], next: "abc"});
  assert.deepEqual(calls, [["GET", {topic:"a-b", subscriptions:"1", marker:"x+y"}, undefined, undefined]]);
  assert.deepEqual(grid.route(new URLSearchParams("subscriptions=1")), {});
});

test("read an event by sequence without reformatting its JSON", async t => {
  const raw = '{ "data": 9007199254740993 }';
  const calls = mock(t, raw);
  assert.equal(await grid.read("orders", "9007199254740995"), raw);
  assert.deepEqual(calls, [["GET", {topic:"orders", sequence:"9007199254740995"}, undefined, undefined]]);
});

test("publish the original array with the topic media type", async t => {
  const calls = mock(t, "");
  const batch = '[{ "data":9007199254740993, "id":"☕" }]';
  await grid.publish("orders", "EventGrid", batch);
  await grid.publish("alerts", "CloudEvent", batch);
  assert.deepEqual(calls, [
    ["POST", {topic:"orders"}, "application/json", batch],
    ["POST", {topic:"alerts"}, "application/cloudevents-batch+json", batch],
  ]);
});
