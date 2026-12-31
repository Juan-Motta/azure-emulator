"""CLI startup contracts. Requires OpenSSL for the all-listeners test."""
from contextlib import chdir, closing, contextmanager, nullcontext
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import sys
import tempfile
import time
import unittest
from urllib.parse import urlsplit

from compatibility import binary_path
from config.probe import certificate
from rest import request
from table_rest import send

BINARY = binary_path()
TEMPLATE = Path(__file__).resolve().parents[1] / "examples/template.json"


def alive(pid):
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False


class Server(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.tmp = self.root / "tmp"
        self.tmp.mkdir()
        self.options = dict(cwd=self.root, env=dict(os.environ, TMPDIR=str(self.tmp), TEMP=str(self.tmp),
                                                     TMP=str(self.tmp)), text=True)

    @contextmanager
    def server(self, *args, stop=signal.SIGTERM):
        # TerminateProcess cannot run Rust destructors; the harness owns this directory.
        state = tempfile.TemporaryDirectory(dir=self.tmp) if os.name == "nt" else nullcontext(str(self.tmp))
        with state as tmp, subprocess.Popen(
            [BINARY, "start", *args], stdout=subprocess.PIPE, cwd=self.root, text=True,
            env=dict(self.options["env"], TMPDIR=tmp, TMP=tmp, TEMP=tmp),
        ) as proc:
            try:
                line = proc.stdout.readline()
                self.assertTrue(line, "no startup output")
                yield line.strip()
            finally:
                if proc.poll() is None:
                    if os.name == "nt":
                        proc.terminate()
                    else:
                        proc.send_signal(stop)
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    raise
            if "--ephemeral" in args and os.name == "posix":
                self.assertEqual(proc.returncode, 0)
            self.assertEqual(proc.stdout.read(), "")


class Startup(Server):
    def test_run(self):
        script = """
import json, os, sys, http.client
from urllib.parse import urlsplit
urls = json.loads(os.environ["AZEMU_ENDPOINTS"])
print(sorted(urls), sys.argv[1:])
client = http.client.HTTPConnection(urlsplit(urls["blob"]).netloc, timeout=3)
client.request("GET", "/devstoreaccount1")
print(client.getresponse().status)
sys.exit(23)
"""
        result = subprocess.run([BINARY, "start", "--ephemeral", "--fixtures", TEMPLATE.with_name("fixtures.json"),
                                 "--run", sys.executable, "-c", script, "--flag", "two words", "$HOME"],
                                capture_output=True, timeout=8, **self.options)
        self.assertEqual(result.returncode, 23, result.stderr)
        self.assertEqual(result.stdout, "['blob', 'queue', 'table'] ['--flag', 'two words', '$HOME']\n403\n")
        self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_repeated_cleanup_after_sqlite_write(self):
        script = """
import json, os, sys
from http.client import HTTPConnection
from urllib.parse import urlsplit
sys.path.insert(0, sys.argv[1])
from table_rest import ENTITY, send
url = json.loads(os.environ["AZEMU_ENDPOINTS"])["table"]
client = HTTPConnection(urlsplit(url).netloc, timeout=3)
status, _, _ = send(client, "POST", "Customers", ENTITY)
sys.exit(23 if status == 201 else 1)
"""
        for attempt in range(10):
            with self.subTest(attempt=attempt):
                result = subprocess.run(
                    [BINARY, "start", "--ephemeral", "--fixtures", TEMPLATE.with_name("fixtures.json"),
                     "--run", sys.executable, "-B", "-c", script, Path(__file__).resolve().parent],
                    capture_output=True, timeout=8, **self.options)
                self.assertEqual(result.returncode, 23, result.stderr)
                self.assertFalse(list(self.tmp.glob("azemu-*")))

    @unittest.skipUnless(os.name == "posix", "Unix process groups")
    def test_run_closes_worker_pipes_on_exit(self):
        script = """
import subprocess, sys
worker = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(8)"])
print(worker.pid, flush=True)
sys.exit(int(sys.argv[1]))
"""
        for code in (0, 23):
            with self.subTest(code=code), subprocess.Popen(
                [BINARY, "start", "--ephemeral", "--run", sys.executable, "-c", script, str(code)],
                stdout=subprocess.PIPE, stderr=subprocess.PIPE, **self.options
            ) as proc:
                try:
                    self.assertEqual(proc.wait(timeout=5), code)
                    worker = int(proc.stdout.readline())
                    out, err = proc.communicate(timeout=2)
                    self.assertEqual((out, err), ("", ""))
                    self.wait_for(lambda: not alive(worker))
                finally:
                    if proc.poll() is None:
                        proc.kill()
                self.assertFalse(list(self.tmp.glob("azemu-*")))

    @unittest.skipUnless(os.name == "posix", "Unix terminal")
    def test_run_terminal_is_noninteractive(self):
        master, slave = os.openpty()
        self.addCleanup(os.close, master)
        self.addCleanup(os.close, slave)
        script = "import sys; print('tty' if sys.stdin.isatty() else repr(sys.stdin.read()))"
        result = subprocess.run([BINARY, "start", "--ephemeral", "--run", sys.executable, "-c", script],
                                stdin=slave, capture_output=True, timeout=5, **self.options)
        self.assertEqual((result.returncode, result.stdout), (0, "''\n"))
        self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_run_preserves_redirected_input(self):
        script = "import sys; sys.stdout.write(sys.stdin.read())"
        result = subprocess.run([BINARY, "start", "--ephemeral", "--run", sys.executable, "-c", script],
                                input="from pipe\n", capture_output=True, timeout=5, **self.options)
        self.assertEqual((result.returncode, result.stdout), (0, "from pipe\n"))
        self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_run_rejections(self):
        for args, code in [
            (["--run", sys.executable, "-V"], 2),
            (["--fail-blob", "1"], 2),
            (["--ephemeral", "--fail-table", "0"], 2),
            (["--ephemeral", "--output", "json", "--run", sys.executable, "-V"], 2),
            (["--ephemeral", "--run", "missing-azemu-command"], 1),
            (["--ephemeral", "--fixtures", "missing", "--run", sys.executable, "-V"], 1),
        ]:
            with self.subTest(args=args):
                result = subprocess.run([BINARY, "start", *args], capture_output=True, timeout=5, **self.options)
                self.assertEqual((result.returncode, result.stdout), (code, ""))
                self.assertTrue(result.stderr)
                self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_run_with_concurrent_retries(self):
        script = """
import json, os, sys
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from http.client import HTTPConnection
from urllib.parse import urlsplit
sys.path.insert(0, sys.argv[1])
from rest import request
urls = json.loads(os.environ["AZEMU_ENDPOINTS"])
def get(_):
    with closing(HTTPConnection(urlsplit(urls["queue"]).netloc, timeout=3)) as client:
        return request(client, "GET", "?comp=list", resource="")[0]
with ThreadPoolExecutor(max_workers=4) as pool:
    print(sorted(pool.map(get, range(8))))
"""
        result = subprocess.run([BINARY, "start", "--ephemeral", "--fail-queue", "3",
                                 "--run", sys.executable, "-B", "-c", script, Path(__file__).resolve().parent],
                                capture_output=True, timeout=8, **self.options)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, "[200, 200, 200, 200, 200, 503, 503, 503]\n")
        self.assertFalse(list(self.tmp.glob("azemu-*")))

    @unittest.skipUnless(os.name == "posix", "Unix signals")
    def test_cancel_run(self):
        script = "import os,time; print(os.getpid(), flush=True); time.sleep(30)"
        with subprocess.Popen([BINARY, "start", "--ephemeral", "--run", sys.executable, "-c", script],
                              stdout=subprocess.PIPE, **self.options) as proc:
            try:
                pid = int(proc.stdout.readline())
                proc.terminate()
                self.assertNotEqual(proc.wait(timeout=5), 0)
                self.assertFalse(alive(pid))
            finally:
                if proc.poll() is None:
                    proc.kill()
        self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_storage_failures(self):
        for _ in range(2):
            with self.server("--ephemeral", "--output", "json", "--fixtures", TEMPLATE.with_name("fixtures.json"),
                             "--fail-blob", "2", "--fail-queue", "1", "--fail-table", "1") as line:
                urls = json.loads(line)
                with closing(HTTPConnection(urlsplit(urls["blob"]).netloc, timeout=3)) as blob:
                    blob.request("GET", "/devstoreaccount1/documents/hello.txt")
                    response = blob.getresponse()
                    response.read()
                    self.assertEqual(response.status, 403)
                    for _ in range(2):
                        status, body, headers = request(blob, "DELETE", "/hello.txt", resource="documents")
                        self.assertEqual((status, headers["x-ms-error-code"]), (503, "ServerBusy"))
                        self.assertIn(b"<Code>ServerBusy</Code>", body)
                    self.assertEqual(request(blob, "GET", "/hello.txt", resource="documents")[:2], (200, b"Hello World"))
                with closing(HTTPConnection(urlsplit(urls["queue"]).netloc, timeout=3)) as queue:
                    self.assertEqual(request(queue, "GET", "/messages", resource="orders")[0], 503)
                    self.assertIn(b"order-001", request(queue, "GET", "/messages", resource="orders")[1])
                with closing(HTTPConnection(urlsplit(urls["table"]).netloc, timeout=3)) as table:
                    status, body, _ = send(table, "GET", "Tables")
                    self.assertEqual((status, body["odata.error"]["code"]), (503, "ServerBusy"))
                    self.assertEqual(send(table, "GET", "Tables")[0], 200)

    def wait_for(self, condition, timeout=5):
        deadline = time.monotonic() + timeout
        while not condition():
            if time.monotonic() >= deadline:
                self.fail("Timed out waiting for startup or shutdown")
            time.sleep(0.005)

    @unittest.skipUnless(os.name == "posix", "Unix process groups and signals")
    def test_cancel_bicep_before_storage(self):
        compiler = self.root / "bicep"
        compiler.write_text("""#!/bin/sh
sleep 5 &
worker=$!
echo "$$ $worker" > starting
mv starting ready
wait "$worker"
echo '{"resources":[]}'
""")
        compiler.chmod(0o700)
        self.options["env"]["PATH"] = str(self.root) + os.pathsep + os.environ["PATH"]
        ready = self.root / "ready"
        with self.server("--ephemeral", "--output", "json") as other:
            for sig in (signal.SIGTERM, signal.SIGINT):
                with self.subTest(sig=sig), subprocess.Popen(
                    [BINARY, "start", "--ephemeral", "--template", "slow.bicep", "--output", "json"],
                    stdout=subprocess.PIPE, stderr=subprocess.PIPE, **self.options,
                ) as proc:
                    try:
                        self.wait_for(ready.exists)
                        pids = list(map(int, ready.read_text().split()))
                        ready.unlink()
                        proc.send_signal(sig)
                        out, err = proc.communicate(timeout=2)
                        self.assertEqual((proc.returncode, out, err), (0, "", ""))
                        self.wait_for(lambda: all(not alive(pid) for pid in pids), timeout=1)
                    finally:
                        if proc.poll() is None:
                            proc.kill()
                    self.assertEqual(len(list(self.tmp.glob("azemu-*"))), 1)
            with closing(HTTPConnection(urlsplit(json.loads(other)["blob"]).netloc, timeout=5)) as conn:
                self.assertEqual(request(conn, "PUT", "?restype=container")[0], 201)
        self.assertFalse(list(self.tmp.glob("azemu-*")))

    @unittest.skipUnless(os.name == "posix", "Unix signals")
    def test_cancel_during_database_startup(self):
        with chdir(self.root):
            certificate()
        with subprocess.Popen(
            [BINARY, "start", "--ephemeral", "--identity-port", "0",
             "--tls-cert", "server.pem", "--tls-key", "server.key", "--output", "json"],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, **self.options,
        ) as proc:
            try:
                self.wait_for(lambda: any(self.tmp.glob("azemu-*/identity.sqlite")))
                proc.terminate()
                out, err = proc.communicate(timeout=10)
                self.assertEqual((proc.returncode, out, err), (0, "", ""))
            finally:
                if proc.poll() is None:
                    proc.kill()
        self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_parallel_isolation_and_cleanup(self):
        args = ("--ephemeral", "--portal", "--output", "json", "--template", TEMPLATE)
        with self.server(*args) as first, self.server(*args, stop=signal.SIGINT) as second:
            a, b = json.loads(first), json.loads(second)
            for urls in (a, b):
                self.assertEqual(set(urls), {"blob", "queue", "table", "portal"})
            self.assertTrue(set(a.values()).isdisjoint(b.values()))
            for urls in (a, b):
                with closing(HTTPConnection(urlsplit(urls["blob"]).netloc, timeout=5)) as client:
                    self.assertEqual(request(client, "PUT", "/one", b"x", resource="documents")[0], 201)
                    self.assertEqual(request(client, "PUT", "?restype=container")[0], 201)
            self.assertEqual(len(list(self.tmp.rglob("azemu-*"))), 2)
        self.assertFalse(list(self.tmp.iterdir()))
        self.assertFalse((self.root / ".azemu").exists())

    def test_all_endpoints_and_explicit_port(self):
        with chdir(self.root):
            certificate()
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        flags = [item for name in ("service-bus", "service-bus-admin", "app-config", "vault",
                                    "cosmos", "identity", "event-grid") for item in ("--" + name + "-port", "0")]
        with self.server("--ephemeral", "--output", "json", "--portal", "--port", str(port),
                         "--tls-cert", "server.pem", "--tls-key", "server.key", *flags) as line:
            urls = json.loads(line)
            self.assertEqual(urls["blob"], f"http://127.0.0.1:{port}/devstoreaccount1")
            schemes = dict(blob="http", queue="http", table="http", portal="http", serviceBus="sb",
                           serviceBusAdmin="http", appConfig="https", vault="https", cosmos="https",
                           identity="https", eventGrid="https")
            self.assertEqual(set(urls), set(schemes))
            for key, scheme in schemes.items():
                url = urlsplit(urls[key])
                self.assertEqual((url.scheme, url.hostname), (scheme, "127.0.0.1"))
                self.assertGreater(url.port, 0)
            with closing(HTTPConnection(urlsplit(urls["portal"]).netloc, timeout=5)) as client:
                client.request("GET", "/api/config", headers={"X-Azemu-Portal": "1"})
                config = json.load(client.getresponse())
                self.assertEqual(config["cosmos"], urls["cosmos"])
                self.assertEqual(config["servicebus"], urls["serviceBus"])
        self.assertFalse(list(self.tmp.glob("azemu-*")))

    def test_persistent_json_and_default_text(self):
        with self.server("--port", "0", "--output", "json") as line:
            self.assertEqual(set(json.loads(line)), {"blob"})
        self.assertTrue((self.root / ".azemu/blob.sqlite").is_file())
        with self.server("--ephemeral") as line:
            self.assertRegex(line, r"^http://127\.0\.0\.1:\d+/devstoreaccount1$")
        self.assertTrue((self.root / ".azemu/blob.sqlite").is_file())

    def test_invalid_start_never_announces_or_touches_persistent_data(self):
        for args in (["--data-dir", "existing"], ["--output", "xml"], ["--template", "missing.json"]):
            result = subprocess.run([BINARY, "start", "--ephemeral", *args], capture_output=True,
                                    timeout=5, **self.options)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(result.stdout, "")
            self.assertFalse(list(self.tmp.glob("azemu-*")))
            self.assertFalse((self.root / "existing").exists())


if __name__ == "__main__":
    unittest.main()
