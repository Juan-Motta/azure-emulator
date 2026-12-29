"""Local ARM deployment through the CLI, checked through signed Storage endpoints."""
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import unittest
from contextlib import closing

from rest import request, server
from table_rest import send

BINARY = os.environ.get("AZEMU_BIN", "target/debug/azemu")
EXAMPLES = Path(__file__).resolve().parents[1] / "examples"


def resource(kind, name):
    return {"type": "Microsoft.Storage/storageAccounts/" + kind,
            "apiVersion": "2023-05-01", "name": "devstoreaccount1/default/" + name}


class Deployment(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.data = self.root / "state"

    def deploy(self, resources=None, parameters=None, error=None, *, preview=False):
        template = EXAMPLES / "template.json"
        if resources is not None:
            template = self.root / "template.json"
            if isinstance(resources, list):
                resources = {"resources": resources}
            template.write_text(resources if isinstance(resources, str) else json.dumps(resources))
        args = [BINARY, "deploy", str(template), "--data-dir", str(self.data)]
        if preview:
            args.append("--preview")
        if parameters:
            args.extend(["--parameters", str(parameters)])
        result = subprocess.run(args, capture_output=True, text=True, timeout=10)
        if error:
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(error, result.stderr)
            self.assertEqual(result.stdout, "")
        else:
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stderr, "")
        return result.stdout

    def test_preview_never_provisions_or_migrates(self):
        params = EXAMPLES / "local.parameters.json"
        self.assertEqual(self.deploy(parameters=params, preview=True).splitlines(), [
            "would create Container documents", "would create Queue jobs",
            "would create Table Customers", "3 to create, 0 existing",
        ])
        self.assertFalse(self.data.exists())
        self.data.mkdir()
        path = self.data / "blob.sqlite"
        with closing(sqlite3.connect(path)) as db:
            db.executescript("""
                CREATE TABLE containers(name TEXT PRIMARY KEY);
                INSERT INTO containers VALUES ('documents');
                CREATE TABLE table_names(name TEXT UNIQUE COLLATE NOCASE);
                INSERT INTO table_names VALUES ('customers');
            """)
        before = path.read_bytes()
        self.assertEqual(self.deploy(parameters=params, preview=True).splitlines(), [
            "existing Container documents", "would create Queue jobs",
            "existing Table Customers", "1 to create, 2 existing",
        ])
        self.assertEqual(path.read_bytes(), before)
        self.assertEqual(list(self.data.iterdir()), [path])

    def test_start_template_before_serving(self):
        params = EXAMPLES / "local.parameters.json"
        with server(self.data, extra=["--template", EXAMPLES / "template.json",
                                      "--parameters", params]) as blob:
            self.assertEqual(request(blob, "GET", "?restype=container&comp=list",
                                     resource="documents")[0], 200)
            self.assertIn("0 to create, 3 existing", self.deploy(parameters=params, preview=True))
        self.assertIn("0 created, 3 existing", self.deploy(parameters=params))

    def test_invalid_start_and_preview_leave_no_state(self):
        invalid = self.root / "bad.json"
        invalid.write_text('{"resources":[{}]}')
        for args, message in [
            (["start", "--port", "0", "--template", invalid], "missing field"),
            (["start", "--parameters", invalid], "--template"),
            (["deploy", invalid, "--preview"], "missing field"),
        ]:
            result = subprocess.run([BINARY, *args, "--data-dir", self.data],
                                    text=True, capture_output=True, timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(message, result.stderr)
            self.assertEqual(result.stdout, "")
            self.assertFalse(self.data.exists())

    def test_redeploy_preserves_storage(self):
        params = EXAMPLES / "local.parameters.json"
        self.assertIn("3 created, 0 existing", self.deploy(parameters=params))
        with server(self.data) as blob:
            status, _, headers = request(blob, "PUT", "/hello", b"hello", resource="documents")
            self.assertEqual(status, 201)
            tag = headers["ETag"]
        with server(self.data, queue=True) as queue:
            body = b"<QueueMessage><MessageText>keep</MessageText></QueueMessage>"
            self.assertEqual(request(queue, "POST", "/messages", body, resource="jobs")[0], 201)
        with server(self.data, table=True) as table:
            row = {"PartitionKey": "p", "RowKey": "r", "Active": True}
            status, stored, _ = send(table, "POST", "Customers", row)
            self.assertEqual(status, 201)
            self.assertIn("0 created, 3 existing", self.deploy(parameters=params))
            self.assertIn("1 created", self.deploy())  # Default orders; jobs must remain.
            self.assertEqual(send(table, "GET", "Customers()")[1]["value"], [stored])
        with server(self.data) as blob:
            status, data, headers = request(blob, "GET", "/hello", resource="documents")
            self.assertEqual((status, data, headers["ETag"]), (200, b"hello", tag))
        with server(self.data, queue=True) as queue:
            status, data, _ = request(queue, "GET", "/messages?peekonly=true", resource="jobs")
            self.assertEqual(status, 200)
            self.assertIn(b"<MessageText>keep</MessageText>", data)

    def test_rejects_entire_plan_before_creating_state(self):
        valid = resource("tableServices/tables", "Orders")
        for invalid, error in [
            (resource("queueServices/queues", "bad--name"), "name"),
            (resource("tableServices/tables", "orders"), "uplicate"),
            (resource("blobServices/containers", "logs") | {"properties": {"publicAccess": "Blob"}}, "properties"),
            (valid | {"type": "Microsoft.Compute/virtualMachines"}, "Microsoft.Compute"),
            (valid | {"name": "another/default/t"}, "account"),
            (valid | {"name": "[variables('name')]"}, "expression"),
            (valid | {"condition": False}, "condition"),
        ]:
            with self.subTest(invalid=invalid):
                self.deploy([valid, invalid], error=error)
                self.assertFalse(self.data.exists())

    def test_parameter_description(self):
        template = json.loads((EXAMPLES / "template.json").read_text())
        param = template["parameters"]["queueName"]
        for invalid in (None, ["text"], {"description": 42}, {"other": "text"}):
            param["metadata"] = invalid
            self.deploy(template, error="Error")
            self.assertFalse(self.data.exists())
        param["metadata"] = {"description": "Pending orders"}
        self.assertIn("created Queue orders", self.deploy(template))

    def test_parameter_validation(self):
        params = self.root / "params.json"
        for key, value in [("unknown", "jobs"), ("queueName", 42), ("queueName", "Invalid")]:
            params.write_text(json.dumps({"parameters": {key: {"value": value}}}))
            self.deploy(parameters=params, error="Error")
            self.assertFalse(self.data.exists())

    def test_rejects_positional_objects(self):
        template = json.loads((EXAMPLES / "template.json").read_text())
        row = resource("tableServices/tables", "Orders")
        override = self.root / "params.json"
        override.write_text('{"parameters":{"queueName":["jobs"]}}')
        array = self.root / "array.json"
        params_file = json.loads((EXAMPLES / "local.parameters.json").read_text())
        array.write_text(json.dumps(list(params_file.values())))
        for source, params in [
            (json.dumps(list(template.values())), None),
            ([list(row.values())], None),
            (template | {"parameters": {"queueName": ["string", "jobs"]}}, None),
            (None, override),
            (None, array),
        ]:
            with self.subTest(source=source, params=params):
                self.deploy(source, parameters=params, error="object")
                self.assertFalse(self.data.exists())

    def test_rejects_duplicate_keys_before_provisioning(self):
        template = (EXAMPLES / "template.json").read_text()
        override = self.root / "params.json"
        override.write_text(r'{"parameters":{"queueName":{"value":"first"},"queue\u004eame":{"value":"second"}}}')
        for key, previous in [("queueName", '{"type":"string"}'), ("publicAccess", '"Blob"'),
                              ("name", '"discarded"'), ("apiVersion", '"discarded"')]:
            with self.subTest(key=key):
                duplicate = template.replace(f'"{key}":', f'"{key}": {previous}, "{key}":', 1)
                self.deploy(duplicate, error="duplicate")
                self.assertFalse(self.data.exists())
        self.deploy(parameters=override, error="duplicate")
        self.assertFalse(self.data.exists())

    def test_explicit_null_is_not_an_omitted_field(self):
        params = EXAMPLES / "local.parameters.json"
        template = json.loads((EXAMPLES / "template.json").read_text())
        account = template["resources"][0]
        table = account["resources"][2]["resources"][0]
        for obj, key in [(table, "properties"), (account, "sku"), (account, "kind"),
                         (account, "location"), (template["parameters"]["queueName"], "defaultValue"),
                         (template, "$schema"), (template, "contentVersion")]:
            with self.subTest(key=key):
                original = obj.get(key)
                obj[key] = None
                self.deploy(template, parameters=params, error="null")
                self.assertFalse(self.data.exists())
                if original is None:
                    del obj[key]
                else:
                    obj[key] = original

    def test_legacy_migration_waits_for_a_writer(self):
        self.data.mkdir()
        with closing(sqlite3.connect(self.data / "blob.sqlite")) as db:
            db.executescript("""
                CREATE TABLE containers(name TEXT PRIMARY KEY, modified TEXT, etag TEXT);
                CREATE TABLE blobs(container TEXT REFERENCES containers(name) ON DELETE CASCADE,
                    name TEXT, modified TEXT, etag TEXT, mime TEXT, data BLOB,
                    PRIMARY KEY(container, name));
                INSERT INTO containers VALUES('documents','old','container-tag');
                INSERT INTO blobs VALUES('documents','file','old','blob-tag','text/plain',X'610062');
                BEGIN IMMEDIATE;
            """)
            args = [BINARY, "deploy", str(EXAMPLES / "template.json"), "--data-dir", str(self.data)]
            with subprocess.Popen(args, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True) as process:
                try:
                    with self.assertRaises(subprocess.TimeoutExpired):
                        process.wait(timeout=0.25)
                finally:
                    db.rollback()
                out, err = process.communicate(timeout=10)
                self.assertEqual(process.returncode, 0, err)
                self.assertEqual(err, "")
                self.assertIn("2 created, 1 existing", out)
            self.assertIn("0 created, 3 existing", self.deploy())
            self.assertEqual(db.execute("SELECT etag,hex(data),md5 FROM blobs").fetchall(),
                             [("blob-tag", "610062", None)])
            self.assertEqual(db.execute("PRAGMA integrity_check").fetchone(), ("ok",))

    def test_compiled_names_and_dependency_order(self):
        queue = resource("queueServices/queues", "jobs")
        table = resource("tableServices/tables", "Customers")
        queue["name"] = "[format('{0}/default/{1}', variables('account'), concat('jo','bs'))]"
        queue["dependsOn"] = [
            "[resourceId('Microsoft.Storage/storageAccounts/tableServices/tables', variables('account'), 'default', 'Customers')]"
        ]
        out = self.deploy({"variables": {"account": "devstoreaccount1"}, "resources": [queue, table]})
        self.assertEqual(out.splitlines(), ["created Table Customers", "created Queue jobs", "2 created, 0 existing"])

    def test_invalid_dependencies_before_storage(self):
        def queue(name, dependency):
            target = f"[resourceId('Microsoft.Storage/storageAccounts/queueServices/queues', 'devstoreaccount1', 'default', '{dependency}')]"
            return resource("queueServices/queues", name) | {"dependsOn": [target]}

        self.deploy([queue("jobs", "absent")], error="missing dependency")
        self.assertFalse(self.data.exists())
        self.deploy([queue("jobs", "tasks"), queue("tasks", "jobs")], error="cycle")
        self.assertFalse(self.data.exists())

    def test_failure_does_not_commit_earlier_creates(self):
        first = resource("blobServices/containers", "first")
        self.assertIn("1 created", self.deploy([first]))
        with closing(sqlite3.connect(self.data / "blob.sqlite")) as db:
            db.execute("""CREATE TRIGGER fail BEFORE INSERT ON containers WHEN NEW.name='fail'
                          BEGIN SELECT RAISE(ABORT, 'forced failure'); END""")
            self.deploy([resource("queueServices/queues", "new-queue"),
                         resource("tableServices/tables", "NewTable"),
                         resource("blobServices/containers", "second"),
                         resource("blobServices/containers", "fail")], error="forced failure")
            self.assertEqual(db.execute("SELECT name FROM containers").fetchall(), [("first",)])
            self.assertEqual(db.execute("SELECT name FROM queues").fetchall(), [])
            self.assertEqual(db.execute("SELECT name FROM table_names").fetchall(), [])


if __name__ == "__main__":
    unittest.main()
