import assert from "node:assert/strict";
import test from "node:test";
import * as api from "../blob.js";

function requests(t, respond = () => new Response(null, { status: 204 })) {
  return t.mock.method(globalThis, "fetch", (path, options) => {
    const headers = new Headers(options.headers);
    assert.equal(headers.get("X-Azemu-Portal"), "1");
    return respond(path, options, headers);
  }).mock;
}

test("config and container operations use the same portal adapter", async t => {
  const config = { account: "local", blob: "http://localhost/local" };
  const calls = requests(t, () => Response.json(config));
  assert.deepEqual(await api.config(), config);
  await api.create("docs");
  await api.remove("docs");
  assert.equal(calls.calls[2].arguments[1].headers["If-Match"], undefined);
  assert.deepEqual(calls.calls.map(({ arguments: [path, init] }) => [path, init.method]), [
    ["/api/config", "GET"],
    ["/api/blob/docs?restype=container", "PUT"],
    ["/api/blob/docs?restype=container", "DELETE"],
  ]);
});

test("copy and deletion preserve exact blob names", async t => {
  const calls = requests(t);
  const name = "a//☕ ?#%/a+b/%2e%2e";
  const path = "docs/a//%E2%98%95%20%3F%23%25/a%2Bb/%252e%252e";
  assert.equal(api.url("http://localhost/local", "docs", name), "http://localhost/local/" + path);
  await api.remove("docs", name, '"listed"');
  assert.equal(calls.calls[0].arguments[1].headers["If-Match"], '"listed"');
  await assert.rejects(api.remove("docs", name), /ETag/);
  assert.equal(calls.callCount(), 1);
  assert.equal(calls.calls[0].arguments[0], "/api/blob/" + path);
  assert.equal(calls.calls[0].arguments[1].method, "DELETE");
});

test("unsafe path segments never reach fetch", async t => {
  const calls = requests(t);
  for (const name of [".", "..", "a/../other", "a/./b"]) {
    assert.throws(() => api.url("http://localhost/local", "docs", name));
    await assert.rejects(api.remove("docs", name, '"listed"'), { status: 400 });
  }
  await assert.rejects(api.remove("docs/other"), { status: 400 });
  assert.equal(calls.callCount(), 0);
});

test("uploads are bounded and cannot overwrite by default", async t => {
  const file = new Blob([new Uint8Array(8 * 1024 * 1024)], { type: "image/png" });
  const calls = requests(t, (path, options, headers) => {
    assert.equal(path, "/api/blob/docs/f");
    assert.equal(options.method, "PUT");
    assert.equal(options.body, file);
    assert.equal(headers.get("x-ms-blob-type"), "BlockBlob");
    assert.equal(headers.get("content-type"), "image/png");
    if (headers.get("if-none-match") === "*") {
      return new Response(null, { status: 409, headers: { "x-ms-error-code": "BlobAlreadyExists" } });
    }
    return new Response(null, { status: 201 });
  });
  await assert.rejects(api.upload("docs", "f", file), { status: 409, message: /BlobAlreadyExists/ });
  await api.upload("docs", "f", file, true);
  await assert.rejects(api.upload("docs", "f", new Blob([file, "x"])), { status: 413 });
  assert.equal(calls.callCount(), 2);
});

test("read pins the inspected version and keeps encoded data raw", async t => {
  const etag = '"version"';
  requests(t, (path, options, headers) => {
    assert.equal(path, "/api/blob/docs/f");
    if (options.method === "HEAD") {
      return new Response(null, { headers: {
        etag, "content-length": "3", "x-azemu-content-encoding": "gzip",
        "x-azemu-content-disposition": "attachment", "x-azemu-cache-control": "private",
        "cache-control": "no-store"
      } });
    }
    assert.equal(options.method, "GET");
    assert.equal(headers.get("if-match"), etag);
    return new Response("raw");
  });
  const info = await api.properties("docs", "f");
  assert.equal(info.size, 3);
  assert.equal(info.encoding, "gzip");
  assert.equal(info.disposition, "attachment");
  assert.equal(info.cache, "private");
  assert.equal(await (await api.read("docs", "f", info.etag)).text(), "raw");
});

test("listing preserves opaque markers and uses prefix without a delimiter", async t => {
  const marker = "\x7f%EF%BF%BE +&";
  requests(t, path => {
    const { pathname, searchParams } = new URL(path, "http://localhost");
    assert.equal(pathname, "/api/blob/docs");
    assert.deepEqual(Object.fromEntries(searchParams), {
      comp: "list", restype: "container", maxresults: "50", prefix: "a b/", marker,
    });
    return new Response(null, { status: 404, headers: { "x-ms-error-code": "ContainerNotFound" } });
  });
  await assert.rejects(api.list("docs", "a b/", marker), { status: 404, message: /ContainerNotFound/ });
});
