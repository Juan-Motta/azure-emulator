import assert from "node:assert/strict";
import test from "node:test";
import * as queue from "../queue.js";

function requests(t, status = 204, headers = {}) {
  const calls = [];
  t.mock.method(globalThis, "fetch", async (path, options) => {
    assert.equal(new Headers(options.headers).get("X-Azemu-Portal"), "1");
    const call = [options.method, path, options.body];
    const generation = options.headers["X-Azemu-Queue-Generation"];
    if (generation) call.push(generation);
    calls.push(call);
    return new Response(null, { status, headers });
  });
  return calls;
}

test("create, clear and remove target separate resources", async t => {
  const calls = requests(t);
  await queue.create("jobs");
  await assert.rejects(queue.clear("jobs"), /generation/);
  await assert.rejects(queue.remove("jobs"), /generation/);
  await queue.clear("jobs", "first");
  await queue.remove("jobs", "second");
  assert.deepEqual(calls, [
    ["PUT", "/api/queue/jobs", undefined],
    ["DELETE", "/api/queue/jobs/messages", undefined, "first"],
    ["DELETE", "/api/queue/jobs", undefined, "second"],
  ]);
});

test("listing and non-consuming peek are distinct from receiving one message", async t => {
  const calls = requests(t, 404, { "x-ms-error-code": "QueueNotFound" });
  const error = { status: 404, message: /QueueNotFound/ };
  await assert.rejects(queue.list("j", "jobs"), error);
  await assert.rejects(queue.peek("jobs"), error);
  await assert.rejects(queue.receive("jobs", 25), error);
  assert.deepEqual(calls, [
    ["GET", "/api/queue/?comp=list&maxresults=50&prefix=j&marker=jobs", undefined],
    ["GET", "/api/queue/jobs/messages?peekonly=true&numofmessages=32", undefined],
    ["GET", "/api/queue/jobs/messages?numofmessages=1&visibilitytimeout=25", undefined],
  ]);
});

test("send escapes XML text and preserves whitespace", async t => {
  const calls = requests(t, 201);
  await queue.send("jobs", " <tag>&☕\n", 300, 2);
  assert.deepEqual(calls[0], [
    "POST", "/api/queue/jobs/messages?messagettl=300&visibilitytimeout=2",
    "<QueueMessage><MessageText> &lt;tag&gt;&amp;☕\n</MessageText></QueueMessage>",
  ]);
});

test("update rotates the receipt used for deletion", async t => {
  const calls = requests(t, 204, { "x-ms-popreceipt": "new", "x-ms-time-next-visible": "later" });
  const message = { id: "one", receipt: "old+/=", text: "old", count: 1 };
  const updated = await queue.update("jobs", message, "new", 0);
  assert.deepEqual(updated, { ...message, text: "new", receipt: "new", nextVisible: "later" });
  await queue.deleteMessage("jobs", updated);
  assert.deepEqual(calls, [
    ["PUT", "/api/queue/jobs/messages/one?popreceipt=old%2B%2F%3D&visibilitytimeout=0",
      "<QueueMessage><MessageText>new</MessageText></QueueMessage>"],
    ["DELETE", "/api/queue/jobs/messages/one?popreceipt=new", undefined],
  ]);
});

test("visibility-only changes do not rewrite the original text", async t => {
  const calls = requests(t, 204, { "x-ms-popreceipt": "new" });
  const original = { id: "one", receipt: "old", text: "one\r\ntwo" };
  const updated = await queue.update("jobs", original, undefined, 0);
  assert.equal(calls[0][2], undefined);
  assert.equal(updated.text, original.text);
});

test("missing receipts and unsafe paths do not reach the server", async t => {
  const calls = requests(t);
  await assert.rejects(queue.deleteMessage("jobs", { id: "one" }), { status: 400 });
  await assert.rejects(queue.update("jobs", { id: "one" }, "x", 1), { status: 400 });
  for (const part of ["", ".", "..", "a/messages", "a\\b"]) {
    await assert.rejects(queue.remove(part), { status: 400 });
    await assert.rejects(queue.deleteMessage("jobs", { id: part, receipt: "r" }), { status: 400 });
  }
  assert.equal(calls.length, 0);
});
