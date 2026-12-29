const assert = require("node:assert/strict");
const { CosmosClient } = require("@azure/cosmos");

const endpoint = "https://127.0.0.1:" + Number(process.argv[2]) + "/";
const standalone = process.argv[4] === "cosmos";

async function read(key, checkResources = false) {
  const client = new CosmosClient({
    endpoint, key: Buffer.from(key).toString("base64"),
    connectionPolicy: { enableEndpointDiscovery: false },
  });
  try {
    const { resource } = await client.getDatabaseAccount();
    const local = [{ name: "Local", databaseAccountEndpoint: endpoint }];
    assert.deepEqual(resource.readableLocations, local);
    assert.deepEqual(resource.writableLocations, local);
    if (checkResources) await resources(client);
  } finally {
    client.dispose();
  }
}

async function resources(client) {
  const orders = client.database("Store").container("Orders");
  assert.deepEqual((await orders.read()).resource.partitionKey.paths, ["/tenant"]);
  if (standalone) assert.equal((await orders.item("same", "a").read()).resource.value, 1);
  assert.equal((await orders.item("same", "b").read()).resource.value, 2);
  const products = client.database("Store").container("Products");
  const query = {
    query: "SELECT * FROM c WHERE c.price >= @min",
    parameters: [{ name: "@min", value: 10 }],
  };
  const pages = products.items.query(query, { partitionKey: "a", maxItemCount: 1 });
  const prices = [];
  while (pages.hasMoreResults()) {
    const page = await pages.fetchNext();
    assert.ok(page.resources.length <= 1, "Page exceeded maxItemCount");
    prices.push(...page.resources.map(p => p.price));
    if (prices.length < 2) assert.ok(page.continuationToken, "Missing continuation token");
  }
  assert.deepEqual(prices.sort(), [10, 20]);
  const values = await products.items.query("SELECT VALUE c.price FROM c WHERE c.price > 10").fetchAll();
  assert.deepEqual(values.resources.sort(), [20, 30]);
  console.log("JavaScript: partitioned and cross-partition queries passed");
  const doc = { id: "js", tenant: "a", value: 1 };
  const { item, resource } = await orders.items.create(doc);
  assert.equal((await item.read()).resource.value, 1);
  const options = { accessCondition: { type: "IfMatch", condition: resource._etag } };
  const { resource: updated } = await item.replace({ ...doc, value: 2 }, options);
  assert.ok(updated._etag && updated._etag !== resource._etag, "Expected a new ETag");
  await assert.rejects(item.replace(doc, options), { code: 412 });
  const { resource: saved } = await item.read();
  assert.equal(saved.value, 2);
  assert.equal(saved._etag, updated._etag);
  assert.equal((await orders.items.upsert({ ...doc, value: 3 })).statusCode, 200);
  await item.delete();
  assert.equal((await item.read()).statusCode, 404);
  console.log("JavaScript: partitioned CRUD and upsert passed");
  const { database } = await client.databases.create({ id: "Node" });
  const spec = { id: "Events", partitionKey: { paths: ["/tenant"] } };
  const { container } = await database.containers.create(spec);
  assert.equal((await database.read()).resource.id, "Node");
  assert.equal((await container.read()).resource.id, "Events");
  const { resources: names } = await database.containers.readAll().fetchAll();
  assert.deepEqual(names.map(c => c.id), ["Events"]);
  await assert.rejects(database.containers.create(spec), { code: 409 });
  await container.delete();
  await assert.rejects(container.read(), { code: 404 });
  if (!standalone) console.log("JavaScript: cross-client read, create, list, conflict and delete passed");
}

async function main() {
  await read("0123456789abcdef".repeat(2), standalone || process.argv[3] === "resources");
  await assert.rejects(read("0".repeat(32)), { code: 401 });
  console.log("JavaScript: Gateway discovery and 401 passed");
}

main().catch(error => {
  console.error(error.message);
  process.exitCode = 1;
});
