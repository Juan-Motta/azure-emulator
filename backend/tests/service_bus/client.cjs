const { ServiceBusClient } = require("@azure/service-bus");
const assert = require("node:assert/strict");
const matrix = process.argv[3] === "--matrix";
const host = matrix ? `127.0.0.1:${Number(process.argv[2])}` : "localhost";

async function exchange(key) {
  const client = new ServiceBusClient(
    `Endpoint=sb://${host};SharedAccessKeyName=RootManageSharedAccessKey;` +
    `SharedAccessKey=${key};UseDevelopmentEmulator=true;`,
    { retryOptions: { maxRetries: 0 } }
  );
  try {
    if (process.argv[2] === "--topics") {
      const billing = client.createReceiver("events", "billing");
      const [copy] = await billing.receiveMessages(1, { maxWaitTimeInMs: 5000 });
      assert.equal(copy.messageId, "event-1");
      await billing.deadLetterMessage(copy, { deadLetterReason: "Review" });
      await client.createSender("events").sendMessages({ body: "node", messageId: "event-2" });
      console.log("JavaScript: billing dead-letter and topic publish passed");
      return;
    }
    if (process.argv[2] === "--enqueue") {
      const producer = client.createSender("phase-two");
      await producer.sendMessages({
        body: Buffer.from([0, 127, 255]), messageId: "node-2", applicationProperties: { source: "node" }
      });
      return;
    }
    const sender = client.createSender("orders");
    await sender.sendMessages({ body: "javascript" });
    if (key === "wrong") return;
    const receiver = client.createReceiver("orders");
    const [message] = await receiver.receiveMessages(1, { maxWaitTimeInMs: 5000 });
    assert.equal(message.body, "javascript");
    await receiver.completeMessage(message);
    await sender.sendMessages({ body: "expired", timeToLive: 100 });
    await new Promise(resolve => setTimeout(resolve, 250));
    await sender.sendMessages({ body: "retry", timeToLive: 60000 });
    const [first] = await receiver.receiveMessages(1, { maxWaitTimeInMs: 5000 });
    assert.equal(first.body, "retry");
    assert.equal(first.deliveryCount, 0);
    const before = first.lockedUntilUtc;
    await new Promise(resolve => setTimeout(resolve, 100));
    assert.ok(await receiver.renewMessageLock(first) > before);
    await receiver.abandonMessage(first);
    const [retry] = await receiver.receiveMessages(1, { maxWaitTimeInMs: 5000 });
    assert.equal(retry.body, "retry");
    assert.equal(retry.sequenceNumber.toString(), first.sequenceNumber.toString());
    assert.notEqual(retry.lockToken, first.lockToken);
    assert.equal(retry.deliveryCount, 1);
    await receiver.deadLetterMessage(retry, { deadLetterReason: "Invalid", deadLetterErrorDescription: "bad data" });
    await receiver.close();
    const dlq = client.createReceiver("orders", { subQueueType: "deadLetter" });
    const [dead] = await dlq.receiveMessages(1, { maxWaitTimeInMs: 5000 });
    assert.equal(dead.body, "retry");
    assert.equal(dead.deadLetterReason, "Invalid");
    assert.equal(dead.deadLetterErrorDescription, "bad data");
    await dlq.completeMessage(dead);
    await dlq.close();

    await sender.sendMessages({ body: "delete" });
    const destructive = client.createReceiver("orders", { receiveMode: "receiveAndDelete" });
    const [deleted] = await destructive.receiveMessages(1, { maxWaitTimeInMs: 5000 });
    assert.equal(deleted.body, "delete");
    await destructive.close();
    const check = client.createReceiver("orders");
    assert.deepEqual(await check.receiveMessages(1, { maxWaitTimeInMs: 1000 }), []);
    await check.close();
    await sender.close();
    if (matrix) await topics(client);
  } finally {
    await client.close();
  }
}

async function topics(client) {
  await client.createSender("events").sendMessages({ body: "created", messageId: "event-1" });
  const billing = client.createReceiver("events", "billing");
  const [copy] = await billing.receiveMessages(1, { maxWaitTimeInMs: 5000 });
  assert.equal(copy.messageId, "event-1");
  assert.equal(copy.body, "created");
  await billing.deadLetterMessage(copy, { deadLetterReason: "Review" });
  const audit = client.createReceiver("events", "audit");
  const [item] = await audit.receiveMessages(1, { maxWaitTimeInMs: 5000 });
  assert.equal(item.messageId, "event-1");
  assert.equal(item.body, "created");
  assert.equal(item.deliveryCount, 0);
  await audit.completeMessage(item);
  const dlq = client.createReceiver("events", "billing", { subQueueType: "deadLetter" });
  const [dead] = await dlq.receiveMessages(1, { maxWaitTimeInMs: 5000 });
  assert.equal(dead.messageId, "event-1");
  assert.equal(dead.body, "created");
  assert.equal(dead.deadLetterReason, "Review");
  await dlq.completeMessage(dead);
  const auditDlq = client.createReceiver("events", "audit", { subQueueType: "deadLetter" });
  for (const receiver of [billing, audit, dlq, auditDlq]) {
    const extra = await receiver.receiveMessages(1, { maxWaitTimeInMs: 500 });
    assert.equal(extra.length, 0, `Unexpected extra message in ${receiver.entityPath}`);
  }
}

async function main() {
  if (["--enqueue", "--topics"].includes(process.argv[2])) return exchange("SAS_KEY_VALUE");
  await assert.rejects(exchange("wrong"), /unauthorized|authentication|401/i);
  await exchange("SAS_KEY_VALUE");
  console.log("JavaScript: invalid key rejected, send/receive, TTL, renewal, abandon and DLQ passed");
}
main().catch(error => { console.error(error); process.exitCode = 1; });
