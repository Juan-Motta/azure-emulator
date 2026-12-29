const assert = require("node:assert/strict");
const { AppConfigurationClient } = require("@azure/app-configuration");

const url = "https://127.0.0.1:" + Number(process.argv[2]);
const app = new AppConfigurationClient(`Endpoint=${url};Id=local;Secret=bG9jYWw=`);

async function main() {
  const id = { key: "Demo:JS/Color", label: "test" };
  const page = [];
  for await (const item of app.listConfigurationSettings({ keyFilter: "Page:*" })) {
    page.push(item.value);
  }
  assert.deepEqual(page, Array.from({ length: 101 }, (_, i) => String(i)));
  const first = await app.addConfigurationSetting({
    ...id, value: "azul ☕", contentType: "text/plain", tags: { owner: "demo" }
  });
  const saved = await app.getConfigurationSetting(id);
  assert.equal(saved.value, "azul ☕");
  assert.equal(saved.tags.owner, "demo");
  assert.equal(saved.contentType, "text/plain");
  const updated = await app.setConfigurationSetting(
    { ...id, value: "green", etag: first.etag }, { onlyIfUnchanged: true });
  assert.notEqual(updated.etag, first.etag);
  await assert.rejects(app.setConfigurationSetting(first, { onlyIfUnchanged: true }), { statusCode: 412 });
  const values = [];
  for await (const item of app.listConfigurationSettings({ keyFilter: "Demo:JS*", labelFilter: "test" })) {
    values.push(item.value);
  }
  assert.deepEqual(values, ["green"]);
  await app.deleteConfigurationSetting(id);
  await assert.rejects(app.getConfigurationSetting(id), { statusCode: 404 });
  console.log("JavaScript CRUD, labels, filters and ETags passed");
}

main().catch(error => { console.error(error.message); process.exitCode = 1; });
