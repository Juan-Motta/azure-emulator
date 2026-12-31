const assert = require("node:assert/strict");
const { AzureKeyCredential, EventGridPublisherClient } = require("@azure/eventgrid");

const url = "https://127.0.0.1:" + Number(process.argv[2]) + "/api/events";
const schema = process.env.PROBE_SCHEMA;
const publisher = key => new EventGridPublisherClient(url, schema, new AzureKeyCredential(key));
const event = n => schema === "CloudEvent"
  ? { source: "/orders", type: "Order.Created", data: { sdk: "javascript", n } }
  : { subject: "/orders", eventType: "Order.Created", dataVersion: "1", data: { sdk: "javascript", n } };

async function main() {
  const client = publisher("local-key");
  await client.send([event(1)]);
  await client.send([event(2), event(3)]);
  await assert.rejects(publisher("wrong").send([event(1)]), { statusCode: 401 });
  console.log("JavaScript: %s single, batch and invalid key passed", schema);
}

main().catch(error => { console.error(error); process.exitCode = 1; });
