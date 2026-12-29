"""Check ephemeral fixture loading through authenticated HTTP and HTTPS requests."""
from contextlib import chdir, closing
from http.client import HTTPConnection, HTTPSConnection
import json
import os
import time
import subprocess
import ssl
import unittest
from urllib.parse import quote, urlsplit
from xml.etree import ElementTree

from integrated import COLLS, DOCS, PK, call
from config.probe import certificate
from ephemeral import BINARY, TEMPLATE, Server
from rest import request
from table_rest import send

EXAMPLE = TEMPLATE.with_name("fixtures.json")


def connect(urls, service):
    return closing(HTTPConnection(urlsplit(urls[service]).netloc, timeout=5))


class Fixtures(Server):
    def write(self, value):
        path = self.root / "data.json"
        path.write_text(value if isinstance(value, str) else json.dumps(value))
        return path

    def https_args(self):
        with chdir(self.root):
            certificate()
        return ("--ephemeral", "--output", "json", "--tls-cert", "server.pem", "--tls-key", "server.key")

    def test_service_bus_example(self):
        path = EXAMPLE.with_name("service-bus-fixtures.json")
        args = ("--ephemeral", "--output", "json", "--fixtures", path)
        with self.server(*args) as line:
            urls = json.loads(line)
            self.assertEqual(set(urls), {"blob", "serviceBus"})
            self.assertRegex(urls["serviceBus"], r"^sb://127\.0\.0\.1:[1-9]\d*$")
        with self.server(*args, "--portal", "--service-bus-port", "0") as line:
            urls = json.loads(line)
            with connect(urls, "portal") as client:
                def peek(query):
                    return call(client, "GET", "/api/servicebus?kind=" + query)["items"]
                self.assertEqual(peek("queue&name=returns"), [])
                orders = peek("queue&name=orders")
                self.assertEqual([m["body"] for m in orders], ["order-1", "order-2"])
                self.assertEqual(len({m["messageId"] for m in orders}), 2)
                topic = "topic&name=events"
                self.assertEqual({s["name"] for s in peek(topic)}, {"billing", "audit"})
                copies = [peek(topic + "&subscription=" + sub)[0] for sub in ("billing", "audit")]
                self.assertEqual(copies[0]["messageId"], copies[1]["messageId"])
                self.assertNotEqual(copies[0]["sequence"], copies[1]["sequence"])
                for m in copies:
                    self.assertEqual((m["encoding"], m["body"], m["deliveryCount"], m["lockedUntil"]),
                                     ("text", "order-created", 0, None))
        self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_mixed_bus_and_storage(self):
        text = "é" * 32768
        path = self.write({"version": 1, "queue": {"jobs": ["storage"]},
                           "serviceBus": {"queues": {"jobs": [text, text]}, "topics": {"empty": {}}}})
        with self.server("--ephemeral", "--output", "json", "--fixtures", path, "--portal") as line:
            urls = json.loads(line)
            with connect(urls, "portal") as client:
                items = call(client, "GET", "/api/servicebus?kind=queue&name=jobs")["items"]
                self.assertEqual([m["body"] for m in items], [text, text])
                self.assertNotEqual(items[0]["messageId"], items[1]["messageId"])
            with connect(urls, "queue") as client:
                self.assertIn(b">storage<", request(client, "GET", "/messages", resource="jobs")[1])

    def test_invalid_topic_exits_without_draining_stderr(self):
        topic = {"subscriptions": ["billing"], "messages": "x" * 65536}
        path = self.write({"version": 1, "serviceBus": {"topics": {"news": topic}}})
        with subprocess.Popen([BINARY, "start", "--ephemeral", "--output", "json", "--fixtures", path],
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, **self.options) as proc:
            try:
                self.assertEqual(proc.wait(timeout=5), 1)
            finally:
                if proc.poll() is None:
                    proc.kill()
                out, error = proc.communicate(timeout=5)
        self.assertEqual(out, "")
        self.assertLess(len(error), 512)
        self.assertRegex(error, r"data.json: invalid fixture.*line 1, column \d+")
        self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_fixture_errors_do_not_echo_input(self):
        marker = "privatecanary"
        value = marker * 6000
        for section in [
            {"serviceBus": {"queues": {"orders": value}}},
            {"blob": {"docs": {"a": value}}},
            {"queue": {"jobs": value}},
            {"table": {"Rows": value}},
            {"cosmos": {"Store": {"Orders": {"partitionKey": "/id", "documents": value}}}},
            {"vault": [value]}, {"appConfig": [value]},
            {"queue": {value: []}}, {"queue": {marker: ["bad\0"]}},
            {"table": {marker: [{}]}},
            {"serviceBus": {"topics": {marker: {"subscriptions": ["bad/name"]}}}},
        ]:
            with self.subTest(service=next(iter(section))):
                path = self.write({"version": 1, **section})
                result = subprocess.run([BINARY, "start", "--ephemeral", "--output", "json", "--fixtures", path],
                                        timeout=5, capture_output=True, **self.options)
                self.assertEqual((result.returncode, result.stdout), (1, ""))
                self.assertLess(len(result.stderr), 512)
                self.assertNotIn(marker, result.stderr)
                self.assertIn("data.json", result.stderr)
                self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_invalid_service_bus_before_discovery(self):
        for bus, reason in [
            ({"queues": {"bad/name": []}}, "serviceBus"),
            ({"queues": {"a": [], "A": []}}, "serviceBus"),
            ({"queues": {"ORDERS": [], "orders": []}}, "serviceBus"),
            ({"queues": {"q": []}, "topics": {"Q": {}}}, "serviceBus"),
            ({"topics": {"orders": {}}}, "serviceBus"),
            ({"topics": {"t": {"subscriptions": ["sub", "SUB"]}}}, "serviceBus"),
            ({"topics": {"t": {"subscriptions": ["x" * 51]}}}, "serviceBus"),
            ({"queues": {"q": ["é" * 32769]}}, "65536"),
            ({"topics": {"t": {"subscriptions": ["a", "b"], "messages": ["x"] * 5001}}}, "10000"),
            ({"topics": {"t": {"subscriptions": ["a", "b"], "messages": ["x" * 65536] * 129}}}, "16 MiB"),
            ({"topics": {"t": {"subscriptions": [str(i) for i in range(1000)]}}}, "1000 resources"),
        ]:
            with self.subTest(reason=reason):
                path = self.write({"version": 1, "serviceBus": bus})
                result = subprocess.run([BINARY, "start", "--ephemeral", "--output", "json", "--fixtures", path],
                                        timeout=5, capture_output=True, **self.options)
                self.assertEqual((result.returncode, result.stdout), (1, ""))
                self.assertIn(reason, result.stderr)
                self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_cosmos_example(self):
        args = self.https_args()
        example = EXAMPLE.with_name("cosmos-fixtures.json")
        with self.server(*args, "--cosmos-port", "0", "--portal", "--fixtures", example) as line:
            urls = json.loads(line)
            with connect(urls, "portal") as client:
                self.assertEqual(call(client, "GET", "/api/config")["cosmos"], urls["cosmos"])
                container = call(client, "GET", COLLS + "/Orders")
                self.assertEqual(container["partitionKey"]["paths"], ["/tenant"])
                point = DOCS + "/order-1"
                west = call(client, "GET", point, headers=PK)
                self.assertEqual(west["items"], [{"sku": "A", "units": 2}])
                self.assertTrue(west["_self"].startswith(container["_self"]))
                east = call(client, "GET", point, headers={**PK, "x-ms-documentdb-partitionkey": '["east"]'})
                self.assertNotEqual(west["_rid"], east["_rid"])
                self.assertEqual(east["total"], 18)
                query = {**PK, "Content-Type": "application/query+json", "x-ms-documentdb-isquery": "true"}
                page = call(client, "POST", DOCS, {"query": "SELECT VALUE c.total FROM c"}, query)
                self.assertEqual(page["Documents"], [42])
                updated = call(client, "PUT", point, {"id": "order-1", "tenant": "west", "total": 99},
                               {**PK, "If-Match": west["_etag"]})
                self.assertNotEqual(west["_etag"], updated["_etag"])
                self.assertEqual(west["_rid"], updated["_rid"])

    def test_cosmos_typed_partitions(self):
        keys = [None, False, 0, "0", {}]
        docs = [{"id": "same", "n": i, "user": {"region": key} if key != {} else {}}
                for i, key in enumerate(keys)]
        path = self.write({"version": 1, "vault": [{"name": "test", "value": "v"}],
                           "cosmos": {"Empty": {}, "Store": {"Orders": {
                               "partitionKey": "/user/region", "documents": docs}}}})
        with self.server(*self.https_args(), "--cosmos-port", "0", "--vault-port", "0",
                         "--portal", "--fixtures", path) as line:
            urls = json.loads(line)
            with connect(urls, "portal") as client:
                self.assertEqual(call(client, "GET", "/api/cosmos/dbs/Empty")["id"], "Empty")
                for i, key in enumerate(keys):
                    headers = {**PK, "x-ms-documentdb-partitionkey": json.dumps([key])}
                    self.assertEqual(call(client, "GET", DOCS + "/same", headers=headers)["n"], i)

    def test_invalid_cosmos_before_discovery(self):
        args = self.https_args()
        dup = {"id": "a", "tenant": 1}
        def fixture(docs, path="/tenant"):
            return {"version": 1, "cosmos": {"Store": {"Orders": {"partitionKey": path, "documents": docs}}}}
        for data, reason in [
            (fixture([]), "--cosmos-port"),
            (fixture([], "/_rid"), "400"),
            (fixture([dup, dict(dup, tenant=1.0)]), "409"),
            (fixture([{"id": "bad/name"}]), "400"),
            (fixture([dict(dup, tenant={})]), "400"),
            (fixture([dict(dup, tenant="é" * 1025)]), "400"),
            (fixture([dict(dup, text="x" * (2 * 1024 * 1024))]), "413"),
            (fixture([dict(dup, values=[1] * 100000)]), "100000 fields"),
            (dict(fixture([dup]), queue={"jobs": ["v"] * 10000}), "10000 records"),
            ({"version": 1, "cosmos": {"Store": {str(i): {"partitionKey": "/id"} for i in range(1000)}}},
             "1000 resources"),
            (json.dumps(fixture([dup])).replace('"tenant": 1', '"tenant": 1, "tenant": 2'), "duplicate document field"),
        ]:
            with self.subTest(reason=reason):
                opts = ("--ephemeral", "--output", "json") if reason.startswith("--") else (*args, "--cosmos-port", "0")
                result = subprocess.run([BINARY, "start", *opts, "--fixtures", self.write(data)],
                                        timeout=5, capture_output=True, **self.options)
                self.assertEqual((result.returncode, result.stdout), (1, ""))
                self.assertIn(reason, result.stderr)
                self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_config_and_secret_reference(self):
        args = self.https_args()
        tls = ssl.create_default_context(cafile=str(self.root / "ca.pem"))
        example = EXAMPLE.with_name("config-fixtures.json")
        for _ in range(2):
            with self.server(*args, "--app-config-port", "0", "--vault-port", "0", "--fixtures", example) as line:
                urls = json.loads(line)
                self.assertEqual(set(urls), {"blob", "appConfig", "vault"})
                with closing(HTTPSConnection(urlsplit(urls["appConfig"]).netloc, context=tls, timeout=5)) as client:
                    default = call(client, "GET", "/kv/Shop%3AMode?api-version=1.0")
                    self.assertEqual(default["value"], "demo")
                    self.assertTrue(default["etag"])
                    test = call(client, "GET", "/kv/Shop%3AMode?api-version=1.0&label=test")
                    self.assertEqual((test["value"], test["tags"]), ("offline", {"team": "shop"}))
                    ref = call(client, "GET", "/kv/Shop%3APassword?api-version=1.0")
                    self.assertEqual(ref["content_type"], "application/vnd.microsoft.appconfig.keyvaultref+json;charset=utf-8")
                    uri = urls["vault"].rstrip("/") + "/secrets/shop-password"
                    self.assertEqual(json.loads(ref["value"]), {"uri": uri})
                with closing(HTTPSConnection(urlsplit(uri).netloc, context=tls, timeout=5)) as client:
                    path = urlsplit(uri).path + "?api-version=7.4"
                    first = call(client, "GET", path)
                    self.assertEqual((first["value"], first["contentType"]), ("demo-only", "text/plain"))
                    self.assertTrue(first["id"].startswith(uri + "/"))
                    rotated = call(client, "PUT", path, {"value": "rotated"})
                    self.assertNotEqual(rotated["id"], first["id"])
                    self.assertEqual(call(client, "GET", path)["value"], "rotated")
                    old = urlsplit(first["id"]).path + "?api-version=7.4"
                    self.assertEqual(call(client, "GET", old)["value"], "demo-only")
        self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_mixed_fixtures(self):
        args = self.https_args()
        tls = ssl.create_default_context(cafile=str(self.root / "ca.pem"))
        for section, port, item, target in [
            ("appConfig", "--app-config-port", {"key": "mode", "value": "v"}, "/kv/mode?api-version=1.0"),
            ("vault", "--vault-port", {"name": "demo", "value": "v"}, "/secrets/demo?api-version=7.4"),
        ]:
            path = self.write({"version": 1, section: [item], "queue": {"jobs": ["ready"]}})
            with self.server(*args, port, "0", "--fixtures", path) as line:
                urls = json.loads(line)
                self.assertEqual(set(urls), {"blob", "queue", section})
                with closing(HTTPSConnection(urlsplit(urls[section]).netloc, context=tls, timeout=5)) as client:
                    self.assertEqual(call(client, "GET", target)["value"], "v")
                with connect(urls, "queue") as client:
                    self.assertIn(b">ready<", request(client, "GET", "/messages", resource="jobs")[1])

    def test_duplicate_secret_attributes(self):
        path = self.write('{"version":1,"vault":[{"name":"demo","value":"never-print-this",'
                          '"attributes":{"enabled":false,"enabled":true}}]}')
        with subprocess.Popen([BINARY, "start", *self.https_args(), "--vault-port", "0", "--fixtures", path],
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, **self.options) as proc:
            try:
                self.assertEqual(proc.stdout.readline(), "")
                self.assertEqual(proc.wait(timeout=5), 1)
                error = proc.stderr.read()
                self.assertIn("duplicate metadata field", error)
                self.assertNotIn("never-print-this", error)
            finally:
                if proc.poll() is None:
                    proc.terminate()

    def test_invalid_config_is_private(self):
        args = self.https_args()
        secret = {"name": "demo", "value": "never-print-this"}
        setting = {"key": "a", "value": "never-print-this"}
        for data, reason in [
            ({"vault": [secret]}, "--vault-port"),
            ({"appConfig": [setting]}, "--app-config-port"),
            ({"vault": [secret, dict(secret, name="DEMO")]}, "vault[1]"),
            ({"vault": [dict(secret, name="bad/name")]}, "vault[0]"),
            ({"vault": [dict(secret, value="x" * 25601)]}, "vault[0]"),
            ({"vault": [dict(secret, attributes={"enabled": secret["value"]})]}, "vault[0]"),
            ({"appConfig": [setting, dict(setting, label="")]}, "appConfig[1]"),
            ({"appConfig": [dict(setting, value="x" * 10240)]}, "appConfig[0]"),
            ({"appConfig": [dict(setting, secret="demo")], "vault": [secret]}, "appConfig[0]"),
            ({"appConfig": [{"key": "a", "secret": "missing"}]}, "appConfig[0]"),
            ({"appConfig": [setting], "queue": {"jobs": ["x"] * 10000}}, "10000 records"),
        ]:
            with self.subTest(reason=reason):
                options = ("--ephemeral", "--output", "json") if reason.startswith("--") else (
                    *args, "--vault-port", "0", "--app-config-port", "0")
                path = self.write({"version": 1, **data})
                result = subprocess.run([BINARY, "start", *options, "--fixtures", path],
                                        timeout=5, capture_output=True, **self.options)
                self.assertEqual((result.returncode, result.stdout), (1, ""))
                self.assertNotIn(secret["value"], result.stderr)
                self.assertIn(reason, result.stderr)
                self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_example_alone_and_with_template(self):
        for extra in ([], ["--template", TEMPLATE]):
            with self.server("--ephemeral", "--fixtures", EXAMPLE, "--output", "json", *extra) as line:
                urls = json.loads(line)
                self.assertEqual(set(urls), {"blob", "queue", "table"})
                with connect(urls, "blob") as client:
                    status, data, headers = request(client, "GET", "/hello.txt", resource="documents")
                    self.assertEqual((status, data), (200, b"Hello World"))
                    self.assertTrue(headers["ETag"] and headers["Content-MD5"])
                with connect(urls, "queue") as client:
                    status, data, _ = request(client, "GET", "/messages?numofmessages=2", resource="orders")
                    self.assertEqual(status, 200)
                    messages = ElementTree.fromstring(data)
                    self.assertEqual([m.findtext("MessageText") for m in messages], ["order-001", "order-002"])
                    self.assertEqual(len({m.findtext("MessageId") for m in messages}), 2)
                    self.assertTrue(all(m.findtext("PopReceipt") for m in messages))
                with connect(urls, "table") as client:
                    status, row, headers = send(client, "GET", "Customers(PartitionKey='customers',RowKey='001')")
                    self.assertEqual((status, row["name"]), (200, "John"))
                    self.assertEqual(row["odata.etag"], headers["ETag"])
                    self.assertTrue(row["Timestamp"])
        self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_literal_names_and_message_text(self):
        name, text = "a/b ?#%2F ñ", "λ <tag> &\r\n"
        path = self.write({"version": 1, "blob": {"docs": {name: {"content": text}}},
                           "queue": {"jobs": [text, text]}})
        with self.server("--ephemeral", "--fixtures", path, "--output", "json") as line:
            urls = json.loads(line)
            self.assertEqual(set(urls), {"blob", "queue"})
            with connect(urls, "blob") as client:
                self.assertEqual(request(client, "GET", "/" + quote(name))[:2], (200, text.encode()))
            with connect(urls, "queue") as client:
                _, data, _ = request(client, "GET", "/messages?peekonly=true&numofmessages=2", resource="jobs")
                self.assertEqual([m.text for m in ElementTree.fromstring(data).iter("MessageText")], [text, text])

    def test_preflight_limits(self):
        wide = {"PartitionKey": "p", "RowKey": "r", **{f"x{i}": i for i in range(9)}}
        for sections, reason in [
            ({"blob": {"docs": {"?" * 1025: {"content": ""}}}}, "invalid blob name"),
            ({"table": {"Rows": [wide] * 10000}}, "100000 fields"),
            ({"queue": {"jobs": ["&" * 500000]}}, "MessageTooLarge"),
            ({"queue": {"jobs": ["x"] * 10000}, "table": {"Rows": [{}]}}, "10000"),
            ({"blob": {f"docs{i}": {} for i in range(1001)}, "queue": {"jobs": ["x" * 65537]}}, "1000"),
            ({"table": {"Rows": [{"PartitionKey": "p", "RowKey": "r", "x": [1]}]}}, "scalar"),
        ]:
            with self.subTest(reason=reason):
                path = self.write({"version": 1, **sections})
                result = subprocess.run([BINARY, "start", "--ephemeral", "--fixtures", path,
                                         "--output", "json"], timeout=12, capture_output=True, **self.options)
                self.assertEqual((result.returncode, result.stdout), (1, ""))
                self.assertIn(reason, result.stderr)
                self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_batch_boundaries(self):
        rows = [{"PartitionKey": "p", "RowKey": str(i), "n": i} for i in range(5000)]
        path = self.write({"version": 1, "queue": {"jobs": ["&" * 65536] + ["x"] * 4999},
                           "table": {"Rows": rows}})
        with self.server("--ephemeral", "--fixtures", path, "--output", "json") as line:
            urls = json.loads(line)
            with connect(urls, "queue") as client:
                _, data, _ = request(client, "GET", "/messages?peekonly=true", resource="jobs")
                self.assertEqual(ElementTree.fromstring(data).findtext(".//MessageText"), "&" * 65536)
            with connect(urls, "table") as client:
                status, row, headers = send(client, "GET", "Rows(PartitionKey='p',RowKey='4999')")
                self.assertEqual((status, row["n"], row["odata.etag"]), (200, 4999, headers["ETag"]))

    def test_rejected_before_discovery(self):
        row = {"PartitionKey": "p", "RowKey": "r"}
        for value in [
            '{"version":1,"queue":{"jobs":[],"jobs":[]}}',
            '{"version":1,"table":{"Rows":[{"PartitionKey":"p","RowKey":"r","RowKey":"s"}]}}',
            {"version": 2}, {"version": 1, "queues": {}}, {"version": 1, "blob": {"BAD": {}}},
            {"version": 1, "blob": {"docs": {"": {"content": "bad"}}}},
            {"version": 1, "queue": {"jobs": ["x" * 65537]}},
            {"version": 1, "queue": {"jobs": ["é" * 32769]}},
            {"version": 1, "queue": {"jobs": ["\ufffe"]}},
            {"version": 1, "queue": {"jobs": ["invalid\u0000text"]}},
            {"version": 1, "table": {"Rows": [], "rows": []}},
            {"version": 1, "table": {"Rows": [{"RowKey": "r"}]}},
            {"version": 1, "queue": {"jobs": ["ok"]}, "table": {"Rows": [row, row]}},
        ]:
            result = subprocess.run([BINARY, "start", "--ephemeral", "--fixtures", self.write(value),
                                     "--output", "json"], timeout=5, capture_output=True, **self.options)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, "")
            self.assertIn("data.json", result.stderr)
            self.assertFalse(list(self.tmp.glob("azemu-*")))

    @unittest.skipUnless(os.name == "posix", "Unix signals")
    def test_cancel_large_load(self):
        path = self.write({"version": 1, "queue": {"jobs": ["x" * 1024] * 10000}})
        with subprocess.Popen([BINARY, "start", "--ephemeral", "--fixtures", path],
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, **self.options) as proc:
            try:
                deadline = time.monotonic() + 10
                while not any(db.stat().st_size > 128 * 1024 for db in self.tmp.glob("azemu-*/blob.sqlite")):
                    self.assertIsNone(proc.poll())
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.005)
                proc.terminate()
                out, err = proc.communicate(timeout=2)
                self.assertEqual((proc.returncode, out, err), (0, "", ""))
            finally:
                if proc.poll() is None:
                    proc.kill()
        self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_requires_ephemeral(self):
        result = subprocess.run([BINARY, "start", "--fixtures", EXAMPLE],
                                capture_output=True, timeout=5, **self.options)
        self.assertEqual(result.returncode, 2)
        self.assertIn("--ephemeral", result.stderr)
        self.assertFalse((self.root / ".azemu").exists())


if __name__ == "__main__":
    unittest.main()
