"""Exercise the official local Bicep compiler and the same ARM deployment path."""
from contextlib import closing
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile
import unittest

from deployment import BINARY, EXAMPLES
from rest import request, server
from table_rest import send

COMPILER = shutil.which("bicep") or shutil.which(str(Path.home() / ".azure/bin/bicep"))


class Bicep(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.source = self.root / "local template.bicep"

    def deploy(self, source, data, env=None):
        return subprocess.run(
            [Path(BINARY).resolve(), "deploy", source, "--data-dir", data,
             "--parameters", EXAMPLES / "local.parameters.json"],
            capture_output=True, text=True, env=env, timeout=60,
        )

    def rejected(self, diagnostic, env=None):
        data = self.root / "state"
        result = self.deploy(self.source, data, env)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")
        self.assertIn(diagnostic, result.stderr)
        self.assertFalse(data.exists())
        self.assertFalse(self.source.with_suffix(".json").exists())

    def test_missing_compiler(self):
        self.source.write_text("param queueName string")
        self.rejected("Bicep CLI not found", dict(os.environ, PATH="", HOME=str(self.root),
                                                  USERPROFILE=str(self.root)))

    @unittest.skipUnless(COMPILER, "requires the official Bicep CLI")
    def test_compiler_diagnostics_before_storage(self):
        self.source.write_text("param queueName =")
        self.rejected("Error BCP")

    @unittest.skipUnless(COMPILER, "requires the official Bicep CLI")
    def test_unsupported_compiled_resource_before_storage(self):
        self.source.write_text("""param queueName string
resource share 'Microsoft.Storage/storageAccounts/fileServices/shares@2023-05-01' = {
  name: 'devstoreaccount1/default/${queueName}'
}
""")
        self.rejected("unsupported resource type")

    @unittest.skipUnless(COMPILER, "requires the official Bicep CLI")
    def test_flat_dependency_and_existing_parent(self):
        self.source.write_text("""param queueName string
resource service 'Microsoft.Storage/storageAccounts/tableServices@2023-05-01' existing = {
  name: 'devstoreaccount1/default'
}
resource customers 'Microsoft.Storage/storageAccounts/tableServices/tables@2023-05-01' = {
  parent: service
  name: 'Customers'
  dependsOn: [orders]
}
resource orders 'Microsoft.Storage/storageAccounts/queueServices/queues@2023-05-01' = {
  name: 'devstoreaccount1/default/${queueName}'
}
""")
        result = self.deploy(self.source, self.root / "state")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines(), [
            "created Queue jobs", "created Table Customers", "2 created, 0 existing",
        ])

    @unittest.skipUnless(COMPILER, "requires the official Bicep CLI")
    def test_preview_start_and_redeploy_across_formats(self):
        source = EXAMPLES / "main.bicep"
        data = self.root / "state"
        params = EXAMPLES / "local.parameters.json"
        preview = subprocess.run([BINARY, "deploy", source, "--preview", "--parameters", params,
                                  "--data-dir", data], text=True, capture_output=True, timeout=60)
        self.assertEqual(preview.returncode, 0, preview.stderr)
        self.assertIn("would create Queue jobs", preview.stdout)
        self.assertFalse(data.exists())
        arm = EXAMPLES / "template.json"
        with server(data, extra=["--template", source, "--parameters", params]) as blob:
            status, _, headers = request(blob, "PUT", "/note", b"keep", resource="documents")
            self.assertEqual(status, 201)
            tag = headers["ETag"]
        with server(data, queue=True) as queue:
            body = b"<QueueMessage><MessageText>keep</MessageText></QueueMessage>"
            self.assertEqual(request(queue, "POST", "/messages", body, resource="jobs")[0], 201)
        with server(data, table=True) as table:
            row = {"PartitionKey": "p", "RowKey": "1", "Active": True}
            status, entity, _ = send(table, "POST", "Customers", row)
            self.assertEqual(status, 201)
            result = self.deploy(arm, data)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("0 created, 3 existing", result.stdout)

        with server(data, extra=["--template", arm, "--parameters", params]) as blob:
            status, content, headers = request(blob, "GET", "/note", resource="documents")
            self.assertEqual((status, content, headers["ETag"]), (200, b"keep", tag))
        with server(data, queue=True) as queue:
            status, content, _ = request(queue, "GET", "/messages?peekonly=true", resource="jobs")
            self.assertEqual(status, 200)
            self.assertIn(b"<MessageText>keep</MessageText>", content)
        with server(data, table=True) as table:
            self.assertEqual(send(table, "GET", "Customers()")[1]["value"], [entity])

    @unittest.skipUnless(COMPILER, "requires the official Bicep CLI")
    def test_equivalent_deployments(self):
        shutil.copyfile(EXAMPLES / "main.bicep", self.source)
        compiled = self.root / "compiled.json"
        compiled.write_bytes(subprocess.check_output(
            [COMPILER, "build", self.source, "--stdout", "--no-restore"], timeout=60))
        for source in (self.source, compiled, EXAMPLES / "template.json"):
            with self.subTest(source=source):
                data = self.root / source.stem
                for summary in ("3 created, 0 existing", "0 created, 3 existing"):
                    result = self.deploy(source, data)
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertIn(summary, result.stdout)
                    self.assertFalse(self.source.with_suffix(".json").exists())
                    with closing(sqlite3.connect(data / "blob.sqlite")) as db:
                        self.assertEqual(db.execute("SELECT name FROM containers").fetchall(), [("documents",)])
                        self.assertEqual(db.execute("SELECT name FROM queues").fetchall(), [("jobs",)])
                        self.assertEqual(db.execute("SELECT name FROM table_names").fetchall(), [("Customers",)])


if __name__ == "__main__":
    unittest.main()
