// Run from backend/ after cargo build, with @azure/storage-blob installed.
const { BlobServiceClient, StorageSharedKeyCredential } = require("@azure/storage-blob");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const { mkdtempSync, rmSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const assert = require("node:assert/strict");
const checkRetry = require("./storage_retry.cjs");

const key = "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";

async function run() {
  const dir = mkdtempSync(join(tmpdir(), "azemu-"));
  const server = spawn(process.env.AZEMU_BIN || "target/debug/azemu", ["start", "--ephemeral", "--fail-blob", "4"],
    { stdio: ["ignore", "pipe", "inherit"], env: { ...process.env, TMPDIR: dir, TEMP: dir, TMP: dir } });
  try {
    const [line] = await Promise.race([
      once(server.stdout, "data"),
      once(server, "exit").then(() => { throw Error("Server exited before startup"); }),
    ]);
    const url = line.toString().trim();
    assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\/devstoreaccount1$/);
    const credential = new StorageSharedKeyCredential("devstoreaccount1", key);
    const client = retries => new BlobServiceClient(url, credential,
      { allowInsecureConnection: true, retryOptions: { maxTries: retries + 1, retryDelayInMs: 10 } });
    await checkRetry(retries => client(retries).getContainerClient("documents").create());
    const container = client(0).getContainerClient("documents");
    const blob = container.getBlockBlobClient("hello.txt");
    const payloads = [Buffer.from("hello"), Buffer.from("other")];
    const results = await Promise.allSettled(payloads.map(data =>
      blob.upload(data, data.length, { conditions: { ifNoneMatch: "*" } })));
    const winner = results.findIndex(result => result.status === "fulfilled");
    assert.notEqual(winner, -1);
    assert.equal(results[1 - winner].reason?.statusCode, 409);
    const names = [];
    for await (const entry of container.listBlobsFlat()) names.push(entry.name);
    assert.deepEqual(names, [blob.name]);
    assert.deepEqual(await blob.downloadToBuffer(), payloads[winner]);
    const replacement = Buffer.from("replacement");
    await blob.upload(replacement, replacement.length);
    assert.deepEqual(await blob.downloadToBuffer(), replacement);
    await blob.delete();
    assert.equal(await blob.exists(), false);
    await container.delete();
    console.log("JavaScript Blob SDK lifecycle, retry and concurrency passed");
  } finally {
    if (server.exitCode === null && !server.signalCode && server.pid) {
      const stopped = once(server, "exit");
      server.kill();
      await stopped;
    }
    rmSync(dir, { recursive: true, force: true });
  }
}
run().catch(error => { console.error(error.message); process.exitCode = 1; });
