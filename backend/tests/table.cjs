// Run from backend/ after cargo build, with @azure/data-tables installed.
const { TableClient, TableServiceClient, AzureNamedKeyCredential } = require("@azure/data-tables");
const { spawn } = require("node:child_process");
const { createInterface } = require("node:readline");
const { once } = require("node:events");
const { mkdtempSync, rmSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const assert = require("node:assert/strict");
const checkRetry = require("./storage_retry.cjs");

const key = "Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==";

async function run() {
  const dir = mkdtempSync(join(tmpdir(), "azemu-"));
  const server = spawn(process.env.AZEMU_BIN || "target/debug/azemu", ["start", "--ephemeral", "--fail-table", "4"],
    { stdio: ["ignore", "pipe", "inherit"], env: { ...process.env, TMPDIR: dir, TEMP: dir, TMP: dir } });
  try {
    const lines = createInterface({ input: server.stdout })[Symbol.asyncIterator]();
    await lines.next(); // Blob
    const { value: url } = await lines.next();
    assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\/devstoreaccount1$/);
    const credential = new AzureNamedKeyCredential("devstoreaccount1", key);
    const options = maxRetries => ({ allowInsecureConnection: true, retryOptions: { maxRetries, retryDelayInMs: 10 } });
    const client = retries => new TableClient(url, "Orders", credential, options(retries));
    await checkRetry(retries => client(retries).createTable());
    const service = new TableServiceClient(url, credential, options(0));
    const table = client(0);
    const names = [];
    for await (const item of service.listTables()) names.push(item.name);
    assert.deepEqual(names, ["Orders"]);
    const keys = { partitionKey: "a", rowKey: "1" };
    await table.createEntity({ ...keys, active: true, count: 1 });
    await table.createEntity({ partitionKey: "b", rowKey: "2" });
    const rows = [];
    for await (const entity of table.listEntities({ queryOptions: { filter: "PartitionKey eq 'a'" } })) {
      rows.push(entity.rowKey);
    }
    assert.deepEqual(rows, ["1"]);
    const before = await table.getEntity("a", "1");
    const counts = [2, 3];
    const results = await Promise.allSettled(counts.map(count =>
      table.updateEntity({ ...keys, count }, "Merge", { etag: before.etag })));
    const winner = results.findIndex(result => result.status === "fulfilled");
    assert.notEqual(winner, -1);
    assert.equal(results[1 - winner].reason?.statusCode, 412);
    const after = await table.getEntity("a", "1");
    assert.equal(after.count, counts[winner]);
    assert.equal(after.active, true);
    assert.notEqual(after.etag, before.etag);
    await table.deleteEntity("a", "1");
    await table.deleteTable();
    console.log("JavaScript Table SDK lifecycle, retry and concurrency passed");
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
