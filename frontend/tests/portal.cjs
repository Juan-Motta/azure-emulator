// Optional end-to-end test. Uses a fresh database, never a running service.
const { chromium } = require("playwright");
const { createServer } = require("node:http");
const { spawn } = require("node:child_process");
const { mkdtempSync, rmSync, readFileSync, writeFileSync } = require("node:fs");
const { tmpdir } = require("node:os");
const { join } = require("node:path");
const { createInterface } = require("node:readline");
const { once } = require("node:events");
const assert = require("node:assert/strict");

async function checkFieldContrast(page) {
  const [border, inside, outside] = await page.locator("#prefix").evaluate(input => {
    const field = getComputedStyle(input);
    return [field.borderColor, field.backgroundColor, getComputedStyle(input.closest(".workspace")).backgroundColor];
  });
  function luminance(rgb) {
    const [r, g, b] = rgb.match(/\d+/g).map(channel => {
      const c = Number(channel) / 255;
      return c <= .04045 ? c / 12.92 : ((c + .055) / 1.055) ** 2.4;
    });
    return .2126 * r + .7152 * g + .0722 * b;
  }
  for (const surface of [inside, outside]) {
    const a = luminance(border), b = luminance(surface);
    assert.ok((Math.max(a,b) + .05) / (Math.min(a,b) + .05) >= 3, border + " on " + surface);
  }
}

async function checkDrafts(page, fields) {
  const url = page.url();
  const requests = [];
  const record = req => requests.push(req.url(), req.postData() || "");
  for (const [selector, value] of Object.entries(fields)) await page.fill(selector, value);
  page.on("request", record);
  for (const language of ["es", "en"]) {
    await page.focus("#language");
    await page.selectOption("#language", language);
    await page.locator(`html[lang="${language}"] #status[aria-busy=false]`).waitFor({state:"attached"});
    assert.equal(page.url(), url);
    for (const [selector, value] of Object.entries(fields)) assert.equal(await page.inputValue(selector), value);
    assert.equal(await page.locator("#account").textContent(), "devstoreaccount1");
    assert.equal(await page.locator("#language:focus").count(), 1);
  }
  page.off("request", record);
  assert.ok(!requests.some(text => text.includes("unsent")));
  assert.ok(!await page.evaluate(() => JSON.stringify([localStorage, sessionStorage, history.state]).includes("unsent")));
}

// Simulate another client emptying the last page during a language change.
async function checkEmptyPage(page, path, json, field, rows) {
  await page.route(path, route => route.fulfill({json}), {times:1});
  await page.fill(field, "unsent");
  await page.selectOption("#language", "es");
  await page.getByText(rows + " elementos en esta página", {exact:true}).waitFor();
  assert.equal(await page.inputValue(field), "unsent");
  await page.selectOption("#language", "en");
  await page.getByText(rows + " items on this page", {exact:true}).waitFor();
}

async function cosmosExplorer(page, click, shot) {
  await click("Cosmos DB");
  await click("Create database");
  await page.getByLabel("Database ID").fill("Store");
  await click("Create");
  await click("Store");
  await click("Create container");
  await page.getByLabel("Container ID").fill("Orders");
  await page.getByLabel("Partition key path").fill("/org/key");
  await click("Create");
  await click("Orders");
  const input = page.getByLabel("Document JSON");
  const order = {id:"order-1", org:{key:"café"}, total:42};
  await click("New document");
  await input.fill(JSON.stringify(order));
  // A draft must not be redirected to a new container with the same name.
  await page.evaluate(async () => {
    const api = await import("/cosmos.js");
    const view = {database:"Store"};
    const {items, parentRid} = await api.page(view);
    await api.remove(view, items[0]);
    await api.create({...view, parentRid}, "Orders", "/org/key");
  });
  await click("Create");
  await page.locator("#error").filter({hasText:"412"}).waitFor();
  assert.ok(await input.evaluate(el => el === document.activeElement));
  await click("Cancel");
  await click("Refresh");
  await click("New document");
  await input.fill(JSON.stringify(order));
  await click("Create");
  await page.getByText("1 item", {exact:true}).waitFor();
  await click("New document");
  await input.fill(JSON.stringify(order));
  await page.locator("dialog button.primary").press("Enter");
  await page.locator("#error").filter({hasText:"409"}).waitFor();
  assert.ok(await input.evaluate(el => el === document.activeElement));
  assert.deepEqual(JSON.parse(await input.inputValue()), order);
  await page.keyboard.press("Escape");
  await click('order-1, Partition key: "café"');
  assert.deepEqual(JSON.parse(await input.inputValue()), order);
  await input.fill(JSON.stringify({...order, total:50}));
  await page.locator("dialog button.primary").press("Enter");
  await page.locator("tbody .link:focus").waitFor();
  await page.keyboard.press("Enter");
  assert.equal(JSON.parse(await input.inputValue()).total, 50);
  await page.evaluate(async () => {
    const api = await import("/cosmos.js");
    const view = {database:"Store", collection:"Orders", path:"/org/key"};
    const {items:[item], parentRid} = await api.page(view);
    view.parentRid = parentRid;
    await api.save(view, JSON.stringify({...item, total:51}), item);
    await api.save(view, JSON.stringify({...item, org:{key:"east"}, total:21}));
  });
  await click("Save");
  await page.locator("#error").filter({hasText:"412"}).waitFor();
  assert.ok(await input.evaluate(el => el === document.activeElement));
  await click("Cancel");
  await click("Refresh");
  await page.getByText("2 items", {exact:true}).waitFor();
  for (const key of ["café", "east"]) {
    for (const action of ["Edit", "Delete"]) {
      const name = action + ' order-1, Partition key: "' + key + '"';
      assert.equal(await page.getByRole("button", {name, exact:true}).count(), 1);
    }
  }
  await checkDrafts(page, {"#sql":"SELECT * FROM c WHERE c.id = 'unsent'"});
  await page.fill("#sql", "SELECT * FROM c");
  await shot("cosmos");
  await page.setViewportSize({width:390, height:800});
  assert.equal(await page.evaluate(() => document.body.scrollWidth),390);
  await shot("cosmos-mobile");
  await page.setViewportSize({width:1280,height:720});
  const sql = "SELECT VALUE c.total FROM c WHERE c.org.key = 'café'";
  await page.getByLabel("SQL query").fill(sql);
  await click("Run query");
  await click("51");
  await page.getByText("Query result", {exact:true}).waitFor();
  await click("Close");
  assert.equal(await page.locator("tbody .actions").count(),0);
  assert.ok(!page.url().includes("SELECT"));
  await click("Reset");
  await click('Delete order-1, Partition key: "café"');
  await click("Delete");
  await page.getByText("1 item", {exact:true}).waitFor();
  assert.match(await page.locator("tbody").innerText(), /east/);
  await page.evaluate(async () => {
    const {save, container} = await import("/cosmos.js");
    const view = {database:"Store", collection:"Orders", path:"/org/key"};
    view.parentRid = (await container(view))._rid;
    for (let i=0; i<25; i++) {
      await save(view,
        JSON.stringify({id:"extra-"+i, org:{key:"east"}}));
    }
  });
  await click("Refresh");
  await page.getByText("25 items on this page").waitFor();
  await click("Next");
  await page.getByText("1 item on this page").waitFor();
  await click("Previous");
  await page.getByText("25 items on this page").waitFor();
  await click("Next");
  await page.getByText("1 item on this page").waitFor();
  const _rid = await page.evaluate(async () => {
    const {container} = await import("/cosmos.js");
    return (await container({database:"Store", collection:"Orders"}))._rid;
  });
  await checkEmptyPage(page, "**/colls/Orders/docs", {_rid, Documents:[]}, "#sql", 25);
  // Simulate an SDK writing an integer that JavaScript cannot represent.
  await page.evaluate(async () => {
    const {request} = await import("/api.js");
    const container = await (await request("/api/cosmos/dbs/Store/colls/Orders")).json();
    await request("/api/cosmos/dbs/Store/colls/Orders/docs", "POST", {
      "X-Azemu-Parent-Rid": container._rid,
      "Content-Type":"application/json", "x-ms-documentdb-partitionkey":'["east"]'
    }, '{"id":"large","org":{"key":"east"},"n":9007199254740993}');
  });
  await page.getByLabel("SQL query").fill("SELECT VALUE c.n FROM c WHERE c.n > 9007199254740992");
  await click("Run query");
  await click("9007199254740993");
  assert.equal(await page.locator("#content pre").innerText(), "9007199254740993");
  await click("Close");
  await page.evaluate(async () => {
    const {save, container} = await import("/cosmos.js");
    const view = {database:"Store", collection:"Orders", path:"/org/key"};
    view.parentRid = (await container(view))._rid;
    for (let i=0; i<103; i++) {
      await save(view, JSON.stringify({id:"pad-"+i, org:{key:"east"}}));
    }
  });
  await page.getByLabel("SQL query").fill("SELECT * FROM c WHERE c.n = -1");
  await click("Run query");
  await page.getByText("No matches on this page").waitFor();
  await click("Next");
  await page.waitForFunction(() => document.querySelector("#status").getAttribute("aria-busy") === "false");
  assert.equal(await page.locator("#next").isDisabled(), true);
  assert.equal(await page.locator("#prev").isDisabled(), false);
  await click("Store");
  await click("Delete Orders");
  await click("Delete");
  await page.getByText("No containers yet").waitFor();
  await click("Databases");
  await click("Delete Store");
  await click("Delete");
  await page.getByText("No databases yet").waitFor();
  await click("Blob Storage");
  await page.getByText("No containers yet").waitFor();
  console.log("Portal Cosmos DB lifecycle, SQL, pagination and stale edits passed");
}

async function tableExplorer(page, click, shot) {
  await click("Table Storage");
  await click("Create table");
  await page.getByLabel("Table name", {exact:true}).fill("Orders");
  await click("Create");
  await click("Orders");
  await page.getByText("No entities yet").waitFor();
  await checkDrafts(page, {"#partition":"unsent-partition", "#row":"unsent-row"});
  await page.fill("#partition", "");
  await page.fill("#row", "");
  await click("Add entity");
  const pk = "O'Brien + café";
  const rk = "order%01";
  const big = "9007199254740993";
  const dialog = page.locator("dialog");
  await dialog.getByLabel("PartitionKey", {exact:true}).fill(pk);
  await dialog.getByLabel("RowKey", {exact:true}).fill(rk);
  async function add(name, type, value) {
    await click("Add property");
    await dialog.getByLabel("Property name").last().fill(name);
    await dialog.getByLabel("Property type").last().selectOption(type);
    await dialog.getByLabel("Property value").last().fill(value);
  }
  await add("OrderId", "Int64", big);
  await add("Description", "String", "<b>sample</b>");
  await click("Insert");
  await page.getByText(big, {exact:true}).waitFor();
  assert.equal(await page.locator("tbody b").count(), 0);
  await page.evaluate(async () => {
    const {insert, query} = await import("/table.js");
    const {generation} = await query("Orders");
    for (let i = 0; i < 33; i++) {
      await insert("Orders", {PartitionKey: "West", RowKey: String(i).padStart(3, "0"), Quantity: i, Active: true}, generation);
    }
  });
  await page.getByLabel("Filter PartitionKey").fill("West");
  await click("Apply");
  await page.getByText("000", {exact:true}).waitFor();
  assert.equal(await page.locator("tbody tr").count(), 32);
  await shot("table");
  await click("Next");
  await page.getByText("032", {exact:true}).waitFor();
  await click("Previous");
  await page.getByText("000", {exact:true}).waitFor();
  await click("Next");
  await page.getByText("032", {exact:true}).waitFor();
  await checkEmptyPage(page, "**/table/Orders()**", {value:[]}, "#row", 32);
  await click("Next");
  await page.getByText("032", {exact:true}).waitFor();
  await click("Delete entity");
  await click("Delete");
  await page.getByText("000", {exact:true}).waitFor();
  assert.equal(await page.locator("tbody tr").count(), 32);
  assert.equal(await page.getByLabel("Filter PartitionKey").inputValue(), "West");
  assert.equal(await page.getByRole("button", {name: "Next", exact:true}).isDisabled(), true);
  assert.equal(new URLSearchParams(new URL(page.url()).hash.slice(1)).has("marker"), false);
  await page.getByLabel("Filter PartitionKey").fill(pk);
  await page.getByLabel("Find RowKey").fill(rk);
  await click("Apply");
  await page.reload();
  await click(rk);
  await dialog.locator("summary").click();
  assert.equal(JSON.parse(await dialog.locator("pre").textContent()).OrderId, big);
  await shot("entity");
  const value = dialog.getByLabel("Property value").first();
  await value.fill("local edit");
  await page.evaluate(async () => {
    const {query, replace} = await import("/table.js");
    const [item] = (await query("Orders")).items;
    await replace("Orders", {...item, Description:"other client"}, item["odata.etag"]);
  });
  await click("Save changes");
  await page.getByRole("alert").filter({hasText:/changed/i}).waitFor();
  assert.equal(await value.inputValue(), "local edit");
  await click("Cancel");
  await click("Refresh");
  await page.getByText("other client", {exact:true}).waitFor();
  await click(rk);
  await dialog.getByLabel("Property value").first().fill("stored");
  await click("Save changes");
  await page.getByText("stored", {exact:true}).waitFor();
  await page.getByText(big, {exact:true}).waitFor();
  await click("Delete entity");
  await click("Delete");
  await page.getByText("No matches").waitFor();
  await click("Add entity");
  await page.evaluate(async () => {
    const t = await import("/table.js");
    await t.remove("Orders", (await t.list()).items[0].generation);
    await t.create("Orders");
  });
  await click("Insert");
  await page.getByRole("alert").filter({hasText:/changed/i}).waitFor();
  assert.equal(await page.evaluate(async () => (await (await import("/table.js")).query("Orders")).items.length), 0);
  await click("Cancel");
  await click("Tables");
  await click("Delete Orders");
  await click("Delete");
  await page.getByText("No tables yet").waitFor();
}

async function crossExplorer(page) {
  await page.evaluate(async () => {
    const blob = await import("/blob.js");
    const queue = await import("/queue.js");
    const table = await import("/table.js");
    await blob.create("shared");
    await blob.upload("shared", "blob.txt", new Blob(["preview"], {type: "text/plain"}));
    await queue.create("shared");
    await queue.send("shared", "queue message");
    await table.create("shared");
    const {generation} = await table.query("shared");
    await table.insert("shared", {PartitionKey: "p", RowKey: "table row"}, generation);
  });

  const press = key => page.keyboard.press(key);
  const focus = () => page.evaluate(() => document.activeElement.id || document.activeElement.tagName);
  await page.locator("#menu").focus();
  await press("Enter");
  assert.equal(await focus(), "home");
  await press("Escape");
  assert.equal(await focus(), "menu");
  assert.equal(await page.locator("#menu").getAttribute("aria-expanded"), "false");

  for (const [id, text] of [["home", "blob.txt"], ["queue-home", "queue message"], ["table-home", "table row"]]) {
    await page.locator("#menu").focus();
    await press("Enter");
    await page.locator("#" + id).focus();
    await press("Enter");
    await page.locator("tbody .link").waitFor();
    assert.equal(await focus(), "H1");
    await page.locator("tbody .link").focus();
    await press("Enter");
    await page.locator("tbody").getByText(text, { exact: true }).waitFor();
    assert.equal(await focus(), "H1");
    assert.equal(await page.locator("thead th").last().textContent(), "Actions");
    assert.equal(await page.locator("#keys").isVisible(), id === "table-home");
    assert.equal(await page.locator("#receive").isVisible(), id === "queue-home");
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth), 390);
    await page.locator("tbody .link").focus();
    await press("Enter");
    await page.locator("dialog").waitFor();
    await press("Escape");
    await page.locator("dialog").waitFor({state: "hidden"});
    assert.equal(await page.locator("tbody .link:focus").count(), 1);
  }

  await page.goBack();
  await page.getByRole("heading", {name: "Tables", exact: true}).waitFor();
  await page.goBack();
  await page.locator("tbody").getByText("queue message").waitFor();
  assert.equal(await page.locator("#keys").isVisible(), false);
  assert.equal(await page.evaluate(async () => (await (await import("/queue.js")).peek("shared")).items[0].count), 0);
}

// Optional local release probe. Never assert machine-specific timing thresholds.
async function measure(page, pid) {
  const { execFileSync } = require("node:child_process");
  const cdp = await page.context().newCDPSession(page);
  async function sample(cycles) {
    await cdp.send("HeapProfiler.collectGarbage");
    const { usedSize } = await cdp.send("Runtime.getHeapUsage");
    const rss = Number(execFileSync("ps", ["-o", "rss=", "-p", String(pid)]));
    console.log({cycles, serverKiB: rss, jsKiB: Math.round(usedSize / 1024)});
  }
  await sample("idle");
  await page.evaluate(async () => {
    const blob = await import("/blob.js");
    const queue = await import("/queue.js");
    const table = await import("/table.js");
    await blob.create("bench");
    await queue.create("bench");
    await table.create("bench");
    const { generation } = await table.query("bench");
    const text = "x".repeat(1024);
    for (let i = 0; i < 32; i++) {
      await blob.upload("bench", i + ".txt", new Blob([text]));
      await queue.send("bench", text);
      await table.insert("bench", {PartitionKey: "p", RowKey: String(i), Text: text}, generation);
    }
  });
  const times = {home: [], "queue-home": [], "table-home": []};
  for (let cycle = 1; cycle <= 45; cycle++) {
    for (const id of Object.keys(times)) {
      const ms = await page.evaluate(async id => {
        const status = document.querySelector("#status");
        const open = button => new Promise((resolve, reject) => {
          const timeout = setTimeout(() => reject(Error("Grid did not settle: " + id)), 5000);
          const observer = new MutationObserver(() => {
            if (status.getAttribute("aria-busy") === "false") {
              observer.disconnect();
              clearTimeout(timeout);
              resolve();
            }
          });
          observer.observe(status, {attributes: true});
          button.click();
        });
        const start = performance.now();
        await open(document.getElementById(id));
        await open(document.querySelector("tbody .link"));
        if (document.querySelectorAll("tbody tr").length !== 32) throw Error("Incomplete grid");
        return performance.now() - start;
      }, id);
      if (cycle > 5) times[id].push(ms);
    }
    if ([5, 25, 45].includes(cycle)) await sample(cycle);
  }
  for (const [id, values] of Object.entries(times)) {
    values.sort((a, b) => a - b);
    console.log(id, {medianMs: (values[19] + values[20]) / 2, p95Ms: values[37]});
  }
}

async function serviceBusExplorer(page, click, shot) {
  const submit = async (action, label, value) => {
    await click(action);
    await page.locator("dialog").getByLabel(label, {exact:true}).fill(value);
    await page.locator("dialog button.primary").press("Enter");
    await page.locator("dialog").waitFor({state:"hidden"});
  };
  const group = name => page.locator("#tree").getByText(name, {exact:true}).click();
  await click("Service Bus");
  await submit("Create queue", "Name", "inbox");
  await click("inbox");
  await submit("Send message", "Message", "café <test>");
  const preview = page.locator("tbody .link").filter({hasText:"café <test>"});
  await preview.click();
  assert.equal(await page.locator("#content pre").innerText(), "café <test>");
  await page.keyboard.press("Escape");
  await click("Dead-letter messages");
  await page.getByText("No messages", {exact:true}).waitFor();
  await click("Active messages");
  await preview.waitFor();
  await shot("servicebus");
  await group("Queues");
  await click("Delete inbox");
  await click("Delete");
  await page.getByRole("button", {name:"Delete inbox"}).waitFor({state:"hidden"});
  await group("Topics");
  await submit("Create topic", "Name", "events");
  await click("events");
  await submit("Create subscription", "Name", "audit");
  await submit("Send message", "Message", "published");
  await click("audit");
  await page.locator("tbody .link").getByText("published").waitFor();
  await page.selectOption("#language", "es");
  await page.selectOption("#theme", "dark");
  await page.setViewportSize({width:320, height:700});
  await page.getByText("Mensajes activos", {exact:true}).waitFor();
  assert.equal(await page.evaluate(() => document.body.scrollWidth), 320);
  await shot("servicebus-mobile");
  await page.setViewportSize({width:1280, height:720});
  await page.selectOption("#language", "en");
  await page.selectOption("#theme", "system");
  await group("Topics");
  await click("Delete events");
  await click("Delete");
  await page.getByText("No topics yet").waitFor();
  await click("Blob Storage");
  await page.getByText("No containers yet").waitFor();
}

async function eventGridExplorer(page, click, shot) {
  await click("Event Grid");
  await page.locator("tbody .link").getByText("alerts").click();
  await click("Publish events");
  const input = page.getByLabel("JSON array");
  await input.fill("[]");
  await click("Publish");
  await page.locator("#error").filter({hasText:"400"}).waitFor();
  assert.equal(await input.inputValue(), "[]");
  assert.ok(await input.evaluate(el => el === document.activeElement));
  const raw = '{"specversion":"1.0","source":"/test","type":"Created","id":"<b>☕</b>","data":9007199254740993}';
  await input.fill("[" + raw + "," + raw + "]");
  await click("Publish");
  const rows = page.locator("tbody .link");
  await rows.nth(1).waitFor();
  assert.notEqual(await rows.first().getAttribute("aria-label"), await rows.nth(1).getAttribute("aria-label"));
  await rows.first().click();
  assert.equal(await page.locator("#content pre").textContent(), raw);
  await page.keyboard.press("Escape");
  await shot("eventgrid");

  // Long, indistinguishable previews must still open and copy the right event.
  const prefix = "a".repeat(200_000);
  const events = ["A", "B"].map(suffix => raw.replace("<b>☕</b>", prefix + suffix));
  await click("Publish events");
  await input.fill("[" + events.join(",") + "]");
  await click("Publish");
  await rows.nth(3).waitFor();
  assert.ok((await rows.first().boundingBox()).height <= 48);
  assert.equal(await rows.first().textContent(), prefix.slice(0, 128) + "…");
  assert.notEqual(await rows.first().getAttribute("aria-label"), await rows.nth(1).getAttribute("aria-label"));
  await rows.first().click();
  assert.equal(await page.locator("#content pre").textContent(), events[1]);
  await page.evaluate(() => Object.defineProperty(navigator, "clipboard", {
    configurable:true, value:{writeText:async value => { window.copiedEvent = value; }},
  }));
  await click("Copy JSON");
  assert.equal(await page.evaluate(() => window.copiedEvent), events[1]);
  await page.evaluate(() => { delete navigator.clipboard; delete window.copiedEvent; });
  await page.keyboard.press("Escape");
  await page.selectOption("#language", "es");
  await page.selectOption("#theme", "dark");
  await page.setViewportSize({width:320, height:700});
  await click("Suscripciones");
  await page.getByRole("button", {name:"audit", exact:true}).waitFor();
  assert.equal(await page.evaluate(() => document.body.scrollWidth), 320);
  await page.setViewportSize({width:1280, height:720});
  await page.selectOption("#language", "en");
  await page.selectOption("#theme", "system");
  await page.getByRole("button", {name:"Events", exact:true}).waitFor();
  await click("audit");
  assert.match(await page.locator("#content pre").textContent(), /Created/);
  await click("Dead letters: documents/alerts/audit/");
  await rows.filter({hasText:/\.json$/}).nth(1).waitFor();
  assert.equal(new URLSearchParams(new URL(page.url()).hash.slice(1)).get("folder"), "alerts/audit/");
  await click("Blob Storage");
  await click("Delete documents");
  await click("Delete");
  await page.getByText("No containers yet").waitFor();
}

async function run() {
  const dir = mkdtempSync(join(tmpdir(), "azemu-ui-"));
  const bus = process.env.SERVICE_BUS ? ["--service-bus-port", "0"] : [];
  const tls = process.env.COSMOS_TLS;
  const cert = process.env.EVENT_GRID_TLS || tls;
  const https = cert ? ["--tls-cert", join(cert, "server.pem"), "--tls-key", join(cert, "server.key")] : [];
  if (tls) https.push("--cosmos-port", "0");
  let receiver;
  if (process.env.EVENT_GRID_TLS) {
    receiver = createServer((req, res) => {
      req.resume();
      if (req.method === "OPTIONS") {
        res.writeHead(200, {"WebHook-Allowed-Origin":"*", "WebHook-Allowed-Rate":"*"});
      } else {
        res.writeHead(400); // Exercise terminal delivery and the real Blob handoff.
      }
      res.end();
    });
    receiver.listen(0, "127.0.0.1");
    await once(receiver, "listening");
    const template = join(dir, "template.json");
    const plan = JSON.parse(readFileSync(join(__dirname, "../../backend/examples/template.json")));
    const account = plan.resources[0];
    account.resources = account.resources.filter(r => r.type === "blobServices");
    writeFileSync(template, JSON.stringify(plan));
    https.push("--template", template);
    const topics = join(dir, "topics.json");
    writeFileSync(topics, JSON.stringify([{name:"alerts", schema:"CloudEvent", key:"local-test-key",
      subscriptions:[{name:"audit", endpoint:"http://127.0.0.1:" + receiver.address().port,
        filter:{includedEventTypes:["Created"]}, deadLetterContainer:"documents"}]}]));
    https.push("--event-grid-port", "0", "--event-grid-topics", topics);
  }
  const server = spawn(process.env.AZEMU_BIN || "backend/target/debug/azemu",
    ["start", "--portal", "--port", "0", "--queue-port", "0", "--table-port", "0",
      "--portal-port", "0", "--data-dir", dir, ...https, ...bus], { stdio: ["ignore", "pipe", "inherit"] });
  let browser;
  try {
    const urls = [];
    for await (const line of createInterface({ input: server.stdout })) {
      urls.push(line);
      if (urls.length === (tls ? 5 : 4)) break;
    }
    assert.equal(urls.length, tls ? 5 : 4);
    browser = await chromium.launch();
    const page = await browser.newPage({locale:"en-US"});
    page.setDefaultTimeout(5000);
    const errors = [];
    page.on("pageerror", e => errors.push(e.message));
    const click = name => page.getByRole("button", { name, exact: true }).first().click();
    const shot = async name => {
      if (process.env.SHOTS) await page.screenshot({path: join(process.env.SHOTS, name + ".png"), animations:"disabled"});
    };
    await page.goto(urls[3]);
    if (receiver) await page.locator("tbody .link").getByText("documents").waitFor();
    else await page.getByText("No containers yet").waitFor();
    if (process.env.PORTAL_BENCH === "1") {
      await measure(page, server.pid);
      assert.deepEqual(errors, []);
      return;
    }
    assert.equal(await page.locator("#servicebus-home").isVisible(), !!bus.length);
    assert.equal(await page.locator("#eventgrid-home").isVisible(), !!process.env.EVENT_GRID_TLS);
    if (process.env.EVENT_GRID_TLS) await eventGridExplorer(page, click, shot);
    if (bus.length) await serviceBusExplorer(page, click, shot);
    const scheme = () => page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    await page.emulateMedia({colorScheme:"light"});
    const light = await scheme();
    await checkFieldContrast(page);
    await page.emulateMedia({colorScheme:"dark"});
    const dark = await scheme();
    await checkFieldContrast(page);
    assert.notEqual(light, dark);
    await page.selectOption("#theme", "light");
    assert.equal(await scheme(), light);
    await page.selectOption("#theme", "dark");
    await page.emulateMedia({colorScheme:"light"});
    await page.selectOption("#language", "es");
    await page.getByText("Crear contenedor", {exact:true}).waitFor();
    assert.equal(await page.locator("html").getAttribute("lang"), "es");
    assert.equal(await scheme(), dark);
    await click("Crear contenedor");
    await page.getByLabel("Nombre del contenedor").fill("datos");
    await click("Cancelar");
    await page.reload();
    await page.getByText("Crear contenedor", {exact:true}).waitFor();
    assert.equal(await page.locator("#theme").inputValue(), "dark");
    await shot("dark-es");
    for (const [service, action] of [["Queue Storage","Crear cola"], ["Table Storage","Crear tabla"],
      ...(tls ? [["Cosmos DB","Crear base de datos"]] : [])]) {
      await click(service);
      await click(action);
      await click("Cancelar");
    }
    await click("Blob Storage");
    await page.getByText("Crear contenedor", {exact:true}).waitFor();
    await page.selectOption("#theme", "system");
    await page.selectOption("#language", "en");
    await page.getByText("No containers yet").waitFor();
    if (tls) await cosmosExplorer(page,click,shot);
    else assert.equal(await page.locator("#cosmos-home").isHidden(),true);
    await shot("start");
    await checkDrafts(page, {"#prefix":"unsent-prefix"});
    await page.fill("#prefix", "");
    // Hold a listing so the loading state can be checked without slowing the server.
    const listing = Promise.withResolvers();
    await page.route("**/api/blob/?comp=list*", route => listing.resolve(route), {times:1});
    await click("Refresh");
    const pending = await listing.promise;
    const skeleton = page.locator(".skeleton");
    await skeleton.waitFor({timeout:1500});
    assert.equal(await skeleton.getAttribute("aria-hidden"), "true");
    await shot("loading");
    await page.emulateMedia({reducedMotion:"reduce"});
    assert.equal(await skeleton.evaluate(el => el.getAnimations({subtree:true}).some(a => a.effect.getTiming().iterations === Infinity)), false);
    await pending.continue();
    await skeleton.waitFor({state:"hidden"});
    await page.getByText("No containers yet").waitFor();
    await page.emulateMedia({reducedMotion:"no-preference"});
    await click("Connections");
    for (const endpoint of urls.slice(0, 3)) {
      assert.ok((await page.locator("dialog").innerText()).includes(endpoint));
    }
    await page.keyboard.press("Escape");
    await click("Create container");
    await page.getByLabel("Container name").fill("demo-files");
    await click("Create");
    await click("demo-files");
    await click("Upload");
    const raw = '{"id":9007199254740993, "n":1e400, "items":' + "[".repeat(750) + "0" + "]".repeat(750) + "}\n";
    const file = { name: "café #1.json", mimeType: "application/json", buffer: Buffer.from(raw) };
    await page.locator('input[type=file]').setInputFiles(file);
    await page.getByLabel("Folder path").fill("sample");
    await click("Upload file");
    await click("sample/");
    await page.getByRole("button", { name: file.name, exact: true }).waitFor();
    await shot("files");
    await click(file.name);
    await page.locator("dialog pre").waitFor();
    const preview = await page.locator("dialog pre").textContent();
    assert.equal(preview.length, raw.length);
    assert.equal(preview, raw);
    await shot("details");
    const download = page.waitForEvent("download");
    await click("Download");
    assert.deepEqual(readFileSync(await (await download).path()), file.buffer);
    await page.keyboard.press("Escape");
    await page.locator("dialog pre").waitFor({state: "detached"});
    await page.reload();
    await click("Delete sample/" + file.name);
    await click("Cancel");
    await click("Delete sample/" + file.name);
    await page.evaluate(async name => {
      const {upload} = await import("/blob.js");
      await upload("demo-files", "sample/" + name, new File(["replacement"], name), true);
    }, file.name);
    await click("Delete");
    await page.getByRole("alert").filter({hasText: /refresh/i}).waitFor();
    await click("Cancel");
    await click("Refresh");
    await click(file.name);
    assert.equal(await page.locator("dialog pre").textContent(), "replacement");
    await click("Close");
    await page.locator("dialog pre").waitFor({state: "detached"});
    await click("Delete sample/" + file.name);
    await click("Delete");
    await page.getByText("No blobs here").waitFor();
    await page.evaluate(() => {
      const transfer = new DataTransfer();
      transfer.items.add(new File(["<b>local</b>"], "test.html", { type: "text/html" }));
      document.dispatchEvent(new DragEvent("drop", {dataTransfer: transfer}));
    });
    await click("Upload file");
    await click("test.html");
    assert.equal(await page.locator("dialog pre").innerText(), "<b>local</b>");
    assert.equal(await page.locator("dialog pre b").count(), 0);
    await page.keyboard.press("Escape");
    await page.getByLabel("Filter by prefix").fill("not-found");
    await click("Apply prefix");
    await page.getByText("No matches").waitFor();
    await page.getByLabel("Filter by prefix").fill("");
    await click("Upload");
    const empty = { name: "test.html", mimeType: "text/html", buffer: Buffer.alloc(0) };
    await page.locator('input[type=file]').setInputFiles(empty);
    await click("Upload file");
    await page.getByText(/already exists/).waitFor();
    await page.getByLabel("Overwrite an existing blob").check();
    await click("Upload file");
    await page.getByText("0 B", {exact: true}).waitFor();
    await page.evaluate(async () => {
      const {upload} = await import("/blob.js");
      for (let i = 0; i < 50; i++) {
        await upload("demo-files", "sample/" + i, new File(["data"], String(i)));
      }
    });
    await click("Refresh");
    await click("Next");
    await page.getByRole("button", {name: "test.html", exact: true}).waitFor();
    await click("Previous");
    await page.getByRole("button", {name: "0", exact: true}).waitFor();
    await page.evaluate(async () => {
      const {upload} = await import("/blob.js");
      for (const name of ["a b.txt", "a  b.txt"]) {
        await upload("demo-files", "sample/" + name, new File([name], name));
      }
    });
    await page.getByLabel("Filter by prefix").fill("a ");
    await click("Apply prefix");
    await page.locator('button[title="Delete sample/a  b.txt"]').click();
    assert.equal(await page.locator("dialog form b").innerText(), "demo-files/sample/a  b.txt");
    await click("Cancel");
    assert.equal(await page.locator("tbody tr").count(), 2);
    await click("Containers");
    await click("Delete demo-files");
    await click("Delete");
    await page.getByText("No containers yet").waitFor();
    await click("Queue Storage");
    await click("Create queue");
    await page.getByLabel("Queue name").fill("jobs");
    await click("Create");
    await click("jobs");
    await page.getByText("No visible messages").waitFor();
    assert.equal(await page.getByLabel("Filter by prefix").isVisible(), false);
    const send = async text => {
      await click("Send message");
      await page.getByLabel("Message text", {exact: true}).fill(text);
      await click("Send");
      await page.locator("dialog").waitFor({state: "hidden"});
    };
    const message = '{"job":"<b>café & tea</b>", "id":9007199254740993}';
    await send(message);
    await page.getByText(message, {exact: true}).waitFor();
    await click("Refresh");
    await page.reload();
    await page.locator("tbody button").first().click();
    assert.equal(await page.locator("dialog pre").textContent(), message);
    assert.equal(await page.locator("dialog pre b").count(), 0);
    await click("Close");
    await shot("queue");
    // Hold a real receive response after the server has already hidden the message.
    const held = Promise.withResolvers();
    const release = Promise.withResolvers();
    await page.route("**/messages?numofmessages=1&visibilitytimeout=*", async route => {
      const response = await route.fetch();
      held.resolve();
      await release.promise;
      await route.fulfill({response});
    }, {times: 1});
    await click("Receive");
    await click("Receive message");
    try {
      await held.promise;
      await page.keyboard.press("Escape");
      assert.ok(await page.locator("dialog").isVisible());
      assert.ok(await page.getByRole("button", { name: "Close", exact: true }).isDisabled());
    } finally {
      release.resolve();
    }
    await page.getByText("Received message", {exact: true}).waitFor();
    assert.equal(await page.getByLabel("Message text", {exact: true}).inputValue(), message);
    assert.equal(await page.locator("dialog dd").filter({hasText: /^1$/}).count(), 1);
    const peek = () => page.evaluate(async () => (await (await import("/queue.js")).peek("jobs")).items);
    assert.equal((await peek()).length, 0);
    await shot("received");
    await page.getByLabel("Message text", {exact: true}).fill("updated");
    await page.getByLabel("Visibility timeout (seconds)").fill("0");
    await click("Update message");
    await page.getByText("Message updated.", {exact: true}).waitFor();
    assert.equal((await peek())[0].text, "updated");
    const editor = page.getByLabel("Message text", {exact: true});
    const timeout = page.getByLabel("Visibility timeout (seconds)");
    await editor.fill("unsubmitted draft");
    await timeout.fill("45");
    await click("Delete message");
    await click("Cancel");
    assert.equal(await editor.inputValue(), "unsubmitted draft");
    assert.equal(await timeout.inputValue(), "45");
    assert.equal((await peek())[0].text, "updated");
    await click("Delete message");
    await click("Delete");
    await page.getByText("No visible messages").waitFor();
    assert.deepEqual(await peek(), []);
    await send("keep until confirmed");
    await click("Clear messages");
    await click("Cancel");
    assert.equal((await peek()).length, 1);
    await click("Receive");
    await click("Receive message");
    await page.getByText("Received message", {exact: true}).waitFor();
    await page.getByLabel("Visibility timeout (seconds)").fill("0");
    await click("Update message");
    await page.getByText("Message updated.", {exact: true}).waitFor();
    const worker = await page.evaluate(async () => (await import("/queue.js")).receive("jobs", 60));
    assert.equal(worker.text, "keep until confirmed");
    await click("Delete message");
    await click("Delete");
    await page.getByRole("alert").filter({hasText: /receipt/i}).waitFor();
    await click("Close");
    await page.getByText("No visible messages").waitFor();
    await click("Clear messages");
    await click("Clear");
    await page.locator("dialog").waitFor({state: "hidden"});
    const missing = await page.evaluate(async message => {
      const queue = await import("/queue.js");
      return queue.deleteMessage("jobs", message).then(() => 204, e => e.status);
    }, worker);
    assert.equal(missing, 404);
    const recreate = () => page.evaluate(async () => {
      const queue = await import("/queue.js");
      const {items} = await queue.list("jobs");
      await queue.remove("jobs", items[0].generation);
      await queue.create("jobs");
      await queue.send("jobs", "new generation");
    });
    await click("Clear messages");
    await recreate();
    await click("Clear");
    await page.getByRole("alert").filter({hasText: /recreated/i}).waitFor();
    assert.equal((await peek())[0].text, "new generation");
    await click("Cancel");
    await click("Queues");
    await click("Delete jobs");
    await recreate();
    await click("Delete");
    await page.getByRole("alert").filter({hasText: /recreated/i}).waitFor();
    assert.equal((await peek())[0].text, "new generation");
    await click("Cancel");
    await click("Refresh");
    await click("Delete jobs");
    await click("Delete");
    await page.getByText("No queues yet").waitFor();
    await tableExplorer(page, click, shot);
    await click("Blob Storage");
    await page.getByText("No containers yet").waitFor();
    await page.setViewportSize({width: 390, height: 800});
    await shot("mobile");
    assert.equal(await page.evaluate(() => document.body.scrollWidth), 390);
    await crossExplorer(page);
    assert.deepEqual(errors, []);
    console.log("Portal connections, Blob, Queue and Table lifecycles passed");
  } finally {
    receiver?.close();
    await browser?.close();
    if (server.exitCode === null && server.kill()) await once(server, "exit");
    rmSync(dir, { recursive: true, force: true });
  }
}
run().catch(error => { console.error(error); process.exitCode = 1; });
