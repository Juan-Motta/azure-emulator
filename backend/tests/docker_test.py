"""Smoke-test a freshly built Compose project on an isolated Linux CI runner."""
from contextlib import closing
from http.client import HTTPConnection
import json
import subprocess
import time
import unittest
from uuid import uuid4

from rest import request
from table_rest import send


class Docker(unittest.TestCase):
    def test_storage(self):
        project = "azemu-test-" + uuid4().hex

        def compose(*args):
            subprocess.run(["docker", "compose", "-p", project, *args], check=True, timeout=180)

        def start():
            compose("up", "-d", "--force-recreate")
            for _ in range(40):
                try:
                    with closing(HTTPConnection("127.0.0.1", 8080, timeout=2)) as portal:
                        portal.request("GET", "/api/config", headers={"X-Azemu-Portal": "1"})
                        response = portal.getresponse()
                        self.assertEqual(response.status, 200)
                        config = json.load(response)
                        for port, service in enumerate(("blob", "queue", "table"), 10000):
                            self.assertEqual(config[service], f"http://127.0.0.1:{port}/devstoreaccount1")
                        return
                except OSError:
                    time.sleep(0.25)
            self.fail("Portal did not start")

        self.addCleanup(compose, "down", "--volumes", "--rmi", "local")
        self.addCleanup(compose, "logs")
        compose("build")
        start()
        compose("images")
        with closing(HTTPConnection("127.0.0.1", 10000, timeout=5)) as blob:
            self.assertEqual(request(blob, "PUT", "?restype=container")[0], 201)
            self.assertEqual(request(blob, "PUT", "/test", b"persistent")[0], 201)
        with closing(HTTPConnection("127.0.0.1", 10001, timeout=5)) as queue:
            self.assertEqual(request(queue, "PUT", "")[0], 201)
        with closing(HTTPConnection("127.0.0.1", 10002, timeout=5)) as table:
            self.assertEqual(send(table, "POST", "Tables", {"TableName": "Orders"})[0], 201)
        container = subprocess.check_output(
            ["docker", "compose", "-p", project, "ps", "-q", "azemu"], text=True, timeout=10).strip()
        compose("stop")
        self.assertEqual(subprocess.check_output(
            ["docker", "wait", container], text=True, timeout=10).strip(), "0")
        start()
        with closing(HTTPConnection("127.0.0.1", 10000, timeout=5)) as blob:
            self.assertEqual(request(blob, "GET", "/test")[:2], (200, b"persistent"))


if __name__ == "__main__":
    unittest.main()
