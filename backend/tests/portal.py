"""Portal transport and interoperability with signed storage endpoints."""
import http.client
import json
import os
from pathlib import Path
import socket
import ssl
import subprocess
import tempfile
import unittest
from contextlib import chdir
import xml.etree.ElementTree as ET
from urllib.parse import urlsplit

from config.probe import certificate
from rest import request, server
from table_rest import send

BINARY = os.environ.get("AZEMU_BIN", "target/debug/azemu")
PORTAL = {"X-Azemu-Portal": "1"}


class Start(unittest.TestCase):
    def test_port_requires_portal(self):
        with tempfile.TemporaryDirectory() as directory:
            result = subprocess.run(
                [BINARY, "start", "--port", "0", "--data-dir", directory, "--portal-port", "0"],
                capture_output=True, text=True, timeout=5)
            self.assertEqual(result.returncode, 2)
            self.assertIn("--portal", result.stderr.split("Usage:")[0].splitlines()[1])
            self.assertEqual(result.stdout, "")
            self.assertFalse(list(Path(directory).iterdir()))

    def test_blob_only_start(self):
        with tempfile.TemporaryDirectory() as directory, server(directory) as client:
            self.assertEqual(request(client, "PUT", "?restype=container")[0], 201)
            client.request("GET", "/api/config", headers=PORTAL)
            with client.getresponse() as response:
                self.assertEqual(response.status, 403)


class PortalServer(unittest.TestCase):
    def start(self, *extra):
        directory = self.enterContext(tempfile.TemporaryDirectory())
        process = self.enterContext(subprocess.Popen(
            [BINARY, "start", "--data-dir", directory, "--port", "0",
             "--queue-port", "0", "--table-port", "0", "--portal", "--portal-port", "0", *extra],
            stdout=subprocess.PIPE, text=True))
        self.addCleanup(process.terminate)
        self.urls = [process.stdout.readline().strip() for _ in range(4)]
        self.assertRegex(self.urls[3], r"^http://127\.0\.0\.1:\d+$")
        self.portal = self.connect(self.urls[3])
        self.blob = self.connect(self.urls[0])
        self.queue = self.connect(self.urls[1])
        self.table = self.connect(self.urls[2])
        return process

    def connect(self, url):
        connection = http.client.HTTPConnection(urlsplit(url).netloc, timeout=5)
        self.addCleanup(connection.close)
        return connection

    def check(self, status, method, path, body=None, headers=PORTAL):
        # Early rejections may close the socket without consuming a request body.
        if status == 403 and body:
            headers = {**headers, "Connection": "close"}
        self.portal.request(method, path, body, headers)
        result = self.portal.getresponse()
        data = result.read()
        self.assertEqual(result.status, status, data)
        self.assertNotIn("Access-Control-Allow-Origin", result.headers)
        self.assertEqual(result.headers["X-Content-Type-Options"], "nosniff")
        return data, result.headers


class ServiceBusPortal(PortalServer):
    def test_disabled(self):
        self.start()
        self.check(200, "GET", "/servicebus.js")
        self.assertNotIn("servicebus", json.loads(self.check(200, "GET", "/api/config")[0]))
        self.check(404, "GET", "/api/servicebus?kind=queue")

    def test_enabled(self):
        self.start("--service-bus-port", "0")
        config = json.loads(self.check(200, "GET", "/api/config")[0])
        self.assertRegex(config["servicebus"], r"^sb://127\.0\.0\.1:\d+$")
        path = "/api/servicebus?kind=queue"
        self.check(403, "GET", path, headers={})
        self.check(403, "PUT", path + "&name=blocked", headers={**PORTAL, "Origin": "https://example.org"})
        items = json.loads(self.check(200, "GET", path)[0])["items"]
        self.assertEqual([item["name"] for item in items], ["orders"])


class EventGridPortal(PortalServer):
    def test_disabled(self):
        self.start()
        self.check(200, "GET", "/eventgrid.js")
        self.assertNotIn("eventgrid", json.loads(self.check(200, "GET", "/api/config")[0]))
        self.check(404, "GET", "/api/eventgrid")

    def test_explorer(self):
        tls = Path(self.enterContext(tempfile.TemporaryDirectory()))
        with chdir(tls):
            certificate()
        receiver = self.enterContext(socket.socket())
        receiver.bind(("127.0.0.1", 0))
        origin = f"http://127.0.0.1:{receiver.getsockname()[1]}"
        hook = dict(name="billing", endpoint=origin + "/private?key=secret",
                    filter={"subjectBeginsWith": "/orders"}, deadLetterContainer="documents")
        topics = [dict(name="orders", schema="EventGrid", key="private-key", subscriptions=[hook]),
                  dict(name="alerts", schema="CloudEvent", key="cloud-key")]
        (tls / "topics.json").write_text(json.dumps(topics))
        process = self.start("--event-grid-port", "0", "--event-grid-topics", tls / "topics.json",
                             "--template", Path(__file__).resolve().parents[1] / "examples/template.json",
                             "--tls-cert", tls / "server.pem", "--tls-key", tls / "server.key")
        config = json.loads(self.check(200, "GET", "/api/config")[0])
        self.assertEqual(config["eventgrid"], process.stdout.readline().strip())
        self.assertNotIn("private-key", json.dumps(config))
        path = "/api/eventgrid"
        orders, alerts = path + "?topic=orders", path + "?topic=alerts"

        def get(url):
            return json.loads(self.check(200, "GET", url)[0])

        self.assertEqual(get(path), {"items": [{"name": "alerts", "schema": "CloudEvent"},
                                               {"name": "orders", "schema": "EventGrid"}], "next": None})
        subscription, = get(orders + "&subscriptions=1")["items"]
        self.assertEqual(subscription["endpoint"], origin)
        self.assertEqual(subscription["filter"]["subjectBeginsWith"], "/orders")
        self.assertEqual(subscription["deadLetterContainer"], "documents")
        self.assertEqual(subscription["cursor"], "0")
        self.check(404, "GET", path + "?topic=missing")
        self.check(405, "DELETE", orders)
        self.check(400, "GET", orders + "&topic=alerts")
        headers = {**PORTAL, "Content-Type": "application/json"}
        event = dict(id="42", subject="/orders", eventType="Created", eventTime="2026-01-01T00:00:00Z",
                     data={"total": 123456789012345678901234567890})
        batch = json.dumps([event] * 26)
        for invalid in [{}, {**headers, "Origin": "https://example.org"}, {**headers, "Host": "example.org"}]:
            self.check(403, "POST", orders, batch, invalid)
        self.check(400, "POST", orders, json.dumps([event, {}]), headers)
        self.check(400, "POST", orders, json.dumps([event] * 5001), headers)
        self.check(413, "POST", orders, " " * (1024 * 1024 + 1), headers)
        self.assertEqual(get(orders)["items"], [])
        self.check(200, "POST", orders, batch, headers)
        page = get(orders)
        self.assertEqual(page["schema"], "EventGrid")
        self.assertEqual(page["items"][0], dict(sequence="26", id="42", subject="/orders",
                                               type="Created", time=event["eventTime"]))
        last = get(orders + "&marker=" + page["next"])
        self.assertIsNone(last["next"])
        self.assertEqual([item["sequence"] for item in page["items"] + last["items"]],
                         [str(i) for i in range(26, 0, -1)])
        self.assertEqual(get(orders + "&sequence=1"), event)
        self.check(404, "GET", alerts + "&sequence=1")
        cloud = '[{"id":"1","specversion":"1.0","type":"Alert","source":"/demo"}]'
        self.check(400, "POST", alerts, cloud, headers)
        self.check(200, "POST", alerts, cloud, {**PORTAL, "Content-Type": "application/cloudevents-batch+json"})
        self.assertEqual(get(alerts)["items"], [dict(sequence="27", id="1", type="Alert", subject=None, time=None)])

        # Portal and HTTPS share history but not authorization.
        context = ssl.create_default_context(cafile=str(tls / "ca.pem"))
        for extra, expected in [(PORTAL, 401), ({"aeg-sas-key": "cloud-key"}, 401),
                                ({"aeg-sas-key": "private-key"}, 200)]:
            conn = http.client.HTTPSConnection(urlsplit(config["eventgrid"]).netloc,
                                               context=context, timeout=5)
            self.addCleanup(conn.close)
            conn.request("POST", "/topics/orders/api/events?api-version=2018-01-01",
                         json.dumps([event]), {"Content-Type": "application/json", **extra})
            with conn.getresponse() as response:
                self.assertEqual(response.status, expected)
        self.assertEqual(get(orders)["items"][0]["sequence"], "28")

        # Only summaries are shortened, in Unicode characters rather than UTF-8 bytes.
        prefix = "📦" * 128
        large = dict(event, id="a" * 200_000, eventType=prefix, subject=prefix + "x")
        self.check(200, "POST", orders, json.dumps([large] * 5), headers)
        summary = self.check(200, "GET", orders)[0]
        self.assertLess(len(summary), 16 * 1024)
        item = json.loads(summary)["items"][0]
        self.assertEqual(item["id"], "a" * 128 + "…")
        self.assertEqual(item["type"], prefix)
        self.assertEqual(item["subject"], prefix + "…")
        self.assertEqual(get(orders + "&sequence=" + item["sequence"]), large)

        embedded = dict(json.loads(cloud)[0], id="abc\0def", subject="xyz\0def", type=prefix + "📦")
        self.check(200, "POST", alerts, json.dumps([embedded]),
                   {**PORTAL, "Content-Type": "application/cloudevents-batch+json"})
        row = get(alerts)["items"][0]
        for key in ("id", "subject"):
            self.assertEqual(row[key], embedded[key])
        self.assertEqual(row["type"], prefix + "…")
        self.assertEqual(get(alerts + "&sequence=" + row["sequence"]), embedded)


class CosmosPortal(PortalServer):
    def test_cosmos_gateway(self):
        tls = Path(self.enterContext(tempfile.TemporaryDirectory()))
        with chdir(tls):
            certificate()
        process = self.start("--cosmos-port", "0", "--tls-cert", tls / "server.pem",
                             "--tls-key", tls / "server.key")
        endpoint = process.stdout.readline().strip()
        self.assertRegex(endpoint, r"^https://127\.0\.0\.1:\d+$")
        config = json.loads(self.check(200, "GET", "/api/config")[0])
        self.assertEqual(config["cosmos"], endpoint)
        dbs = "/api/cosmos/dbs"
        for headers in [{}, {**PORTAL, "Origin": "http://example.invalid"},
                        {**PORTAL, "Host": "example.invalid"}]:
            self.check(403, "POST", dbs, '{"id":"Store"}', headers)
        self.check(405, "PATCH", dbs)
        _, db = self.check(201, "POST", dbs, '{"id":"Store"}')
        collections = dbs + "/Store/colls"
        parent = "X-Azemu-Parent-Rid"
        database_rid = json.loads(self.check(200, "GET", collections)[0])["_rid"]
        definition = '{"id":"Orders","partitionKey":{"paths":["/tenant"]}}'
        db_headers = {**PORTAL, parent: database_rid}
        container_body, container = self.check(201, "POST", collections, definition, db_headers)
        docs = collections + "/Orders/docs"
        point = docs + "/caf%C3%A9"
        pk = {**PORTAL, "x-ms-documentdb-partitionkey": '["west"]'}
        doc = {"id": "café", "tenant": "west"}
        create = {**pk, parent: json.loads(container_body)["_rid"]}
        _, first = self.check(201, "POST", docs, json.dumps(doc), create)
        self.check(201, "POST", docs, json.dumps({**doc, "id": "next"}), create)
        query = {**pk, "Content-Type": "application/query+json",
                 "x-ms-documentdb-isquery": "true", "x-ms-max-item-count": "1"}
        sql = '{"query":"SELECT * FROM c"}'
        page, headers = self.check(200, "POST", docs, sql, query)
        self.assertEqual(json.loads(page)["_rid"], create[parent])
        query["x-ms-continuation"] = headers["x-ms-continuation"]
        end, headers = self.check(200, "POST", docs, sql, query)
        self.assertNotIn("x-ms-continuation", headers)
        self.assertEqual({json.loads(p)["Documents"][0]["id"] for p in (page, end)},
                         {"café", "next"})
        stale = {**pk, "If-Match": first["ETag"]}
        _, updated = self.check(200, "PUT", point, json.dumps({**doc, "n": 2}), stale)
        self.check(412, "DELETE", point, headers=stale)
        self.assertEqual(json.loads(self.check(200, "GET", point, headers=pk)[0])["n"], 2)
        self.check(204, "DELETE", point, headers={**pk, "If-Match": updated["ETag"]})
        self.check(404, "GET", point, headers=pk)
        self.check(204, "DELETE", collections + "/Orders", headers={**PORTAL, "If-Match": container["ETag"]})
        # Reusing both names must not redirect an open create form into the new parent.
        self.check(201, "POST", collections, definition, db_headers)
        self.check(412, "POST", docs, json.dumps(doc), create)
        self.check(400, "POST", docs, json.dumps(doc), pk)
        self.check(404, "GET", point, headers=pk)
        self.check(204, "DELETE", dbs + "/Store", headers={**PORTAL, "If-Match": db["ETag"]})
        self.check(201, "POST", dbs, '{"id":"Store"}')
        self.check(412, "POST", collections, definition, db_headers)
        self.check(400, "POST", collections, definition)
        self.assertEqual(json.loads(self.check(200, "GET", collections)[0])["DocumentCollections"], [])


class Portal(PortalServer):
    def setUp(self):
        self.start()

    def test_assets_and_config(self):
        frontend = Path(__file__).resolve().parents[2] / "frontend"
        for path in ["/", "/app.js", "/api.js", "/blob.js", "/queue.js", "/styles.css",
                     "/table.js", "/table-view.js", "/cosmos.js", "/cosmos-view.js", "/ui.js", "/i18n.js"]:
            data, headers = self.check(200, "GET", path, headers={})
            self.assertEqual(data, (frontend / (path[1:] or "index.html")).read_bytes())
            self.assertIn("frame-ancestors 'none'", headers["Content-Security-Policy"])
        self.check(404, "GET", "/README.md")
        data, _ = self.check(200, "GET", "/api/config", headers={**PORTAL, "Origin": self.urls[3]})
        config = json.loads(data)
        self.assertEqual([config[k] for k in ("blob", "queue", "table")], self.urls[:3])
        self.assertEqual(config["account"], "devstoreaccount1")
        self.assertTrue(config["key"])
        self.assertNotIn("cosmos", config)
        self.check(404, "GET", "/api/cosmos/dbs")

    def test_request_boundaries(self):
        for headers in [{}, {**PORTAL, "Origin": "http://127.0.0.1:9"},
                        {**PORTAL, "Host": "example.invalid"}, {"X-Azemu-Portal": "0"}]:
            self.check(403, "GET", "/api/config", headers=headers)
            self.check(403, "PUT", "/api/blob/docs?restype=container", headers=headers)
            self.check(403, "POST", "/api/queue/docs/messages", headers=headers)
            self.check(403, "GET", "/api/queue/docs/messages", headers=headers)
            self.check(403, "GET", "/api/table/Tables", headers=headers)
            self.check(403, "POST", "/api/table/Tables", headers=headers)
        self.check(405, "POST", "/api/blob/")
        self.check(405, "OPTIONS", "/api/blob/")
        self.check(405, "OPTIONS", "/api/queue/")
        for method in ("HEAD", "MERGE", "PATCH", "OPTIONS"):
            self.check(405, method, "/api/table/Orders")
        self.assertEqual(request(self.blob, "GET", "?restype=container")[0], 404)

    def test_table_recreation_invalidates_deletion(self):
        tables = "/api/table/Tables"
        target = tables + "('Orders')"
        key = "X-Azemu-Table-Generation"
        name = {"TableName": "Orders"}
        self.check(201, "POST", tables, json.dumps(name))
        original = json.loads(self.check(200, "GET", tables)[0])["value"][0]["AzemuGeneration"]
        self.assertIsInstance(original, str)
        self.assertEqual(send(self.table, "GET", "Tables")[1]["value"], [name])
        self.assertEqual(send(self.table, "DELETE", "Tables('Orders')")[0], 204)
        self.assertEqual(send(self.table, "POST", "Tables", name)[0], 201)
        self.check(400, "DELETE", target)
        _, error = self.check(412, "DELETE", target, headers={**PORTAL, key: original})
        self.assertEqual(error["x-ms-error-code"], "TableGenerationMismatch")
        fresh = json.loads(self.check(200, "GET", tables)[0])["value"][0]["AzemuGeneration"]
        self.assertNotEqual(fresh, original)
        self.check(204, "DELETE", target, headers={**PORTAL, key: fresh})
        self.assertEqual(send(self.table, "GET", "Tables")[1]["value"], [])

    def test_table_integral_double_survives_browser_parsing(self):
        self.assertEqual(send(self.table, "POST", "Tables", {"TableName": "Orders"})[0], 201)
        data = {"PartitionKey": "a", "RowKey": "1", "Rate": 3.0, "Count": 3}
        self.assertEqual(send(self.table, "POST", "Orders", data)[0], 201)
        point = "Orders(PartitionKey='a',RowKey='1')"
        self.assertNotIn("Rate@odata.type", send(self.table, "GET", point)[1])
        page = json.loads(self.check(200, "GET", "/api/table/Orders()")[0])
        item = json.loads(self.check(200, "GET", "/api/table/" + point)[0])
        for entity in (page["value"][0], item):
            self.assertEqual(entity.get("Rate@odata.type"), "Edm.Double")
            self.assertNotIn("Count@odata.type", entity)

    def test_insert_requires_the_displayed_table(self):
        name = {"TableName": "Orders"}
        self.check(201, "POST", "/api/table/Tables", json.dumps(name))
        path = "/api/table/Orders"
        key = "X-Azemu-Table-Generation"
        old = self.check(200, "GET", path)[1].get(key)
        data = json.dumps({"PartitionKey": "a", "RowKey": "b"})
        self.check(400, "POST", path, data)
        self.assertTrue(old)
        self.assertEqual(send(self.table, "DELETE", "Tables('Orders')")[0], 204)
        self.assertEqual(send(self.table, "POST", "Tables", name)[0], 201)
        self.check(412, "POST", path, data, {**PORTAL, key: old})
        self.assertEqual(send(self.table, "GET", "Orders()")[1]["value"], [])
        new = self.check(200, "GET", path)[1][key]
        self.check(201, "POST", path, data, {**PORTAL, key: new})
        self.assertEqual(self.check(200, "GET", path + "(PartitionKey='a',RowKey='b')")[1][key], new)

    def test_wide_portal_pages_resume_at_first_unread_key(self):
        self.assertEqual(send(self.table, "POST", "Tables", {"TableName": "Orders"})[0], 201)
        fields = {f"Data{i}": "A" * 84000 for i in range(12)}
        fields.update({f"Data{i}@odata.type": "Edm.Binary" for i in range(12)})
        for i in range(6):
            data = {"PartitionKey": "p", "RowKey": str(i), **fields}
            self.assertEqual(send(self.table, "POST", "Orders", data)[0], 201)
        path = "/api/table/Orders()?$filter=PartitionKey%20eq%20'p'"
        page, headers = self.check(200, "GET", path)
        self.assertLessEqual(len(page), 4 * 1024 * 1024)
        pk = headers["x-ms-continuation-nextpartitionkey"]
        rk = headers["x-ms-continuation-nextrowkey"]
        rest, end = self.check(200, "GET", f"{path}&NextPartitionKey={pk}&NextRowKey={rk}")
        self.assertNotIn("x-ms-continuation-nextrowkey", end)
        rows = json.loads(page)["value"] + json.loads(rest)["value"]
        self.assertEqual([row["RowKey"] for row in rows], list("012345"))
        self.assertEqual(len(send(self.table, "GET", "Orders()")[1]["value"]), 6)

    def test_table_entity_conditions(self):
        self.assertEqual(send(self.table, "POST", "Tables", {"TableName": "Orders"})[0], 201)
        path = "/api/table/Orders"
        entity = {"PartitionKey": "a'b", "RowKey": "雪 +%", "active": True}
        item = "Orders(PartitionKey='a''b',RowKey='%E9%9B%AA%20%2B%25')"
        target = "/api/table/" + item
        self.check(400, "PUT", target, json.dumps(entity))
        key = "X-Azemu-Table-Generation"
        headers = {**PORTAL, key: self.check(200, "GET", path)[1][key]}
        self.check(201, "POST", path, json.dumps(entity), headers)
        self.check(409, "POST", path, json.dumps(entity), headers)
        page = self.check(200, "GET", path + "?$filter=PartitionKey%20eq%20'a''b'&$top=1")[0]
        self.assertEqual(json.loads(page)["value"][0]["RowKey"], entity["RowKey"])
        tag = self.check(200, "GET", target)[1]["ETag"]
        self.assertEqual(send(self.table, "GET", item)[1]["odata.etag"], tag)
        for headers in (PORTAL, {**PORTAL, "If-Match": "*"}):
            self.check(400, "PUT", target, "{}", headers)
            self.check(400, "DELETE", target, headers=headers)
        stale = {**PORTAL, "If-Match": tag}
        _, changed = self.check(204, "PUT", target, '{"active":false}', stale)
        self.check(412, "PUT", target, "{}", stale)
        self.check(412, "DELETE", target, headers=stale)
        self.assertFalse(send(self.table, "GET", item)[1]["active"])
        self.check(204, "DELETE", target, headers={**PORTAL, "If-Match": changed["ETag"]})
        self.assertEqual(send(self.table, "GET", item)[0], 404)

    def test_queue_and_container_are_independent(self):
        self.check(201, "PUT", "/api/queue/docs")
        self.check(405, "POST", "/api/blob/docs/messages")
        self.check(404, "GET", "/api/blob/docs?restype=container")
        self.check(201, "PUT", "/api/blob/docs?restype=container")
        listing, _ = self.check(200, "GET", "/api/queue/?comp=list&prefix=do")
        self.assertEqual(ET.fromstring(listing).findtext("Queues/Queue/Name"), "docs")
        generation = ET.fromstring(listing).find("Queues/Queue").attrib["Generation"]
        self.check(204, "DELETE", "/api/queue/docs", headers={**PORTAL, "X-Azemu-Queue-Generation": generation})
        self.assertEqual(request(self.queue, "GET", "/messages?peekonly=true")[0], 404)
        self.assertEqual(request(self.blob, "GET", "?restype=container")[0], 200)

    def test_queue_recreation_invalidates_destructive_confirmations(self):
        path = "/api/queue/docs"
        messages = path + "/messages"
        key = "X-Azemu-Queue-Generation"
        self.check(201, "PUT", path)
        listing = self.check(200, "GET", "/api/queue/?comp=list")[0]
        original = ET.fromstring(listing).find("Queues/Queue").attrib["Generation"]
        self.assertEqual(self.check(200, "GET", messages + "?peekonly=true")[1][key], original)
        status, data, _ = request(self.queue, "GET", "?comp=list", resource="")
        self.assertEqual(status, 200)
        self.assertNotIn("Generation", ET.fromstring(data).find("Queues/Queue").attrib)
        self.assertEqual(request(self.queue, "DELETE", "")[0], 204)
        self.assertEqual(request(self.queue, "PUT", "")[0], 201)
        body = b"<QueueMessage><MessageText>new</MessageText></QueueMessage>"
        self.assertEqual(request(self.queue, "POST", "/messages", body)[0], 201)
        for target in (messages, path):
            self.check(400, "DELETE", target)
            _, error = self.check(412, "DELETE", target, headers={**PORTAL, key: original})
            self.assertEqual(error["x-ms-error-code"], "QueueGenerationMismatch")
            status, data, headers = request(self.queue, "GET", "/messages?peekonly=true")
            self.assertEqual(status, 200)
            self.assertNotIn(key, headers)
            self.assertEqual(ET.fromstring(data)[0].findtext("MessageText"), "new")

    def test_queue_message_lifecycle(self):
        path = "/api/queue/docs/messages"
        body = b"<QueueMessage><MessageText>a &amp; b</MessageText></QueueMessage>"
        self.assertEqual(request(self.queue, "PUT", "")[0], 201)
        self.check(201, "POST", path, body)
        peek, _ = self.check(200, "GET", path + "?peekonly=true")
        message = ET.fromstring(peek)[0]
        self.assertEqual(message.findtext("MessageText"), "a & b")
        self.assertIsNone(message.find("PopReceipt"))
        received, _ = self.check(200, "GET", path + "?visibilitytimeout=60")
        current = ET.fromstring(received)[0]
        self.assertEqual(current.findtext("MessageId"), message.findtext("MessageId"))
        self.assertEqual(current.findtext("DequeueCount"), "1")
        self.assertEqual(len(ET.fromstring(request(self.queue, "GET", "/messages?peekonly=true")[1])), 0)
        target = path + "/" + current.findtext("MessageId") + "?popreceipt="
        stale = target + current.findtext("PopReceipt")
        _, headers = self.check(204, "PUT", stale + "&visibilitytimeout=0",
                                body.replace(b"a &amp; b", b"updated"))
        _, error = self.check(400, "DELETE", stale)
        self.assertEqual(error["x-ms-error-code"], "PopReceiptMismatch")
        peek = ET.fromstring(request(self.queue, "GET", "/messages?peekonly=true")[1])
        self.assertEqual(peek[0].findtext("MessageText"), "updated")
        self.check(204, "DELETE", target + headers["x-ms-popreceipt"])
        self.assertEqual(len(ET.fromstring(self.check(200, "GET", path + "?peekonly=true")[0])), 0)
        self.assertEqual(request(self.queue, "POST", "/messages", body)[0], 201)
        _, peek_headers = self.check(200, "GET", path + "?peekonly=true")
        key = "X-Azemu-Queue-Generation"
        self.check(204, "DELETE", path, headers={**PORTAL, key: peek_headers[key]})
        self.assertEqual(len(ET.fromstring(request(self.queue, "GET", "/messages?peekonly=true")[1])), 0)

    def test_shared_data_plane(self):
        container = "/api/blob/docs?restype=container"
        name = "/folder/a%2Bb%23.txt"
        path = "/api/blob/docs" + name
        self.check(201, "PUT", container)
        self.assertIn(b"<Name>docs</Name>", self.check(200, "GET", "/api/blob/?comp=list")[0])
        self.check(201, "PUT", path, b"raw", {
            **PORTAL, "x-ms-blob-type": "BlockBlob", "Content-Encoding": "gzip",
            "Content-Type": "text/html", "Content-Disposition": "inline",
            "x-ms-blob-cache-control": "public",
        })
        self.assertEqual(request(self.blob, "GET", name)[:2], (200, b"raw"))
        self.blob.request("GET", "/devstoreaccount1/docs" + name, headers=PORTAL)
        with self.blob.getresponse() as response:
            self.assertEqual(response.status, 403)
        self.check(403, "GET", path, headers={})
        self.assertIn(b"folder/a+b#", self.check(200, "GET", container + "&comp=list&prefix=folder%2Fa%2B")[0])
        _, headers = self.check(200, "HEAD", path)
        self.assertEqual(headers["Content-Length"], "3")
        data, headers = self.check(206, "GET", path, headers={**PORTAL, "Range": "bytes=1-2"})
        self.assertEqual(data, b"aw")
        self.assertNotIn("Content-Encoding", headers)
        self.assertEqual(headers["X-Azemu-Content-Encoding"], "gzip")
        self.assertNotIn("Content-Disposition", headers)
        self.assertEqual(headers["X-Azemu-Content-Disposition"], "inline")
        self.assertEqual(headers["Cache-Control"], "no-store")
        self.assertEqual(headers["X-Azemu-Cache-Control"], "public")
        self.check(202, "DELETE", path)
        self.check(202, "DELETE", container)


if __name__ == "__main__":
    unittest.main()
