// Run from backend/ after cargo build, with @azure/storage-queue installed.
const { QueueServiceClient, StorageSharedKeyCredential } = require("@azure/storage-queue");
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
  const server = spawn(process.env.AZEMU_BIN || "target/debug/azemu", ["start", "--ephemeral", "--fail-queue", "4"],
    { stdio: ["ignore", "pipe", "inherit"], env: { ...process.env, TMPDIR: dir, TEMP: dir, TMP: dir } });
  try {
    const lines = createInterface({ input: server.stdout })[Symbol.asyncIterator]();
    await lines.next(); // Blob
    const { value: url } = await lines.next();
    assert.match(url, /^http:\/\/127\.0\.0\.1:\d+\/devstoreaccount1$/);
    const credential = new StorageSharedKeyCredential("devstoreaccount1", key);
    const client = retries => new QueueServiceClient(url, credential,
      { allowInsecureConnection: true, retryOptions: { maxTries: retries + 1, retryDelayInMs: 10 } });
    await checkRetry(retries => client(retries).getQueueClient("jobs").create());
    const service = client(0);
    const queue = service.getQueueClient("jobs");
    const other = service.getQueueClient("jobs-two");
    await other.create();
    const names = [];
    for await (const page of service.listQueues({ prefix: "jobs" }).byPage({ maxPageSize: 1 })) {
      for (const item of page.queueItems) names.push(item.name);
    }
    assert.deepEqual(names, ["jobs", "jobs-two"]);
    await queue.sendMessage("original");
    const responses = await Promise.all([queue.receiveMessages(), queue.receiveMessages()]);
    const messages = responses.flatMap(r => r.receivedMessageItems);
    assert.equal(messages.length, 1);
    const [message] = messages;
    assert.equal(message.messageText, "original");
    assert.equal(message.dequeueCount, 1);
    const updated = await queue.updateMessage(message.messageId, message.popReceipt, "updated & visible", 0);
    assert.notEqual(updated.popReceipt, message.popReceipt);
    assert.equal((await queue.peekMessages()).peekedMessageItems[0].messageText, "updated & visible");
    await queue.deleteMessage(message.messageId, updated.popReceipt);
    await queue.sendMessage("clear this");
    await queue.clearMessages();
    assert.equal((await queue.peekMessages()).peekedMessageItems.length, 0);
    await queue.delete();
    await other.delete();
    console.log("JavaScript Queue SDK lifecycle, retry and concurrency passed");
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
