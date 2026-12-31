"""Exercise real Event Grid deliveries with isolated local HTTP(S) receivers."""
from contextlib import ExitStack, chdir, closing, contextmanager
from http.client import HTTPSConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
from queue import Queue
import sqlite3
import ssl
import subprocess
import sys
import tempfile
from threading import Event, Thread
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "config"))
from probe import certificate, run

binary = Path(sys.argv[1]).resolve()
work = Path.cwd()
args = [binary, "start", "--port", "0", "--event-grid-port", "0", "--output", "json",
        "--tls-cert", "server.pem", "--tls-key", "server.key"]
config = ["--event-grid-topics", "topics.json"]
received = Queue()
offline = Event()
offline.set()
release = Event()
denied = Event()
missing_rate = Event()
wrong_code = Event()
redirected = Event()
attempts = Queue()
replacement = Event()
challenged = Event()
resume_read = Event()


class Receiver(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_OPTIONS(self):
        origin = self.headers["WebHook-Request-Origin"]
        assert origin
        self.send_response(200)
        if self.path != "/denied":
            self.send_header("WebHook-Allowed-Origin", origin)
            if self.path == "/no-rate":
                missing_rate.set()
            else:
                self.send_header("WebHook-Allowed-Rate", "*")
        else:
            denied.set()
        self.end_headers()

    def do_POST(self):
        assert "aeg-sas-key" not in self.headers
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.headers["aeg-event-type"] == "SubscriptionValidation":
            assert body[0]["eventType"] == "Microsoft.EventGrid.SubscriptionValidationEvent"
            if self.path == "/redirect":
                self.send_response(307)
                self.send_header("Location", "/trap")
                self.end_headers()
                redirected.set()
                return
            if self.path == "/trap":
                received.put(("redirect followed", None))
            code = body[0]["data"]["validationCode"]
            if self.path == "/reused" and replacement.is_set():
                challenged.set()
                code = "not-the-code"
            if self.path == "/wrong":
                code = "not-the-code"
                wrong_code.set()
            answer = json.dumps({"validationResponse": code}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(answer)))
            self.end_headers()
            self.wfile.write(answer)
            return
        assert self.headers["aeg-event-type"] == "Notification"
        assert self.headers["aeg-subscription-name"] == self.path.strip("/")
        if self.path == "/policy":
            status = int(body[0]["id"])
            attempts.put((status, int(self.headers["aeg-delivery-count"]), time.monotonic()))
            self.send_response(status)
            self.end_headers()
            return
        if self.path == "/slow" and offline.is_set():
            assert release.wait(5)
            self.send_response(503)
            self.end_headers()
            failed.set()
            return
        received.put((self.path, body))
        if self.path == "/reader":
            assert resume_read.wait(5)
        self.send_response(204)
        self.end_headers()


@contextmanager
def receiver(tls, port=0):
    with ThreadingHTTPServer(("127.0.0.1", port), Receiver) as server:
        if tls:
            ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
            ctx.load_cert_chain("server.pem", "server.key")
            server.socket = ctx.wrap_socket(server.socket, server_side=True)
        Thread(target=server.serve_forever, daemon=True).start()
        try:
            yield f"{'https' if tls else 'http'}://127.0.0.1:{server.server_port}"
        finally:
            server.shutdown()


@contextmanager
def start(*options):
    with subprocess.Popen([*args, *options], stdout=subprocess.PIPE, text=True) as process:
        try:
            host = json.loads(process.stdout.readline())["eventGrid"].split("//")[1]
            with closing(HTTPSConnection(host, context=ssl.create_default_context(cafile="ca.pem"), timeout=4)) as conn:
                yield conn
        finally:
            process.terminate()


def publish(conn, events, key="orders-key", media="application/json"):
    conn.request("POST", "/api/events?api-version=2018-01-01", json.dumps(events),
                 {"aeg-sas-key": key, "Content-Type": media})
    response = conn.getresponse()
    assert response.status == 200, response.status
    response.read()


def wait_for_ack(name, sequence, directory=".azemu"):
    for _ in range(100):
        with closing(sqlite3.connect(Path(directory) / "blob.sqlite")) as db:
            row = db.execute("SELECT cursor FROM event_grid_subscriptions WHERE name=?", (name,)).fetchone()
        if row == (sequence,):
            return
        time.sleep(.05)
    raise AssertionError((name, row))


def configure(url, *names):
    hooks = [dict(name=name, endpoint=f"{url}/{name}") for name in names]
    path.write_text(json.dumps([dict(grid, subscriptions=hooks)]))


def checkpoint_failure():
    with receiver(False) as url:
        configure(url, "blocked", "healthy")
        with start(*config, "--data-dir", "fault") as conn, closing(sqlite3.connect("fault/blob.sqlite")) as db:
            db.execute("""CREATE TRIGGER fail BEFORE UPDATE OF cursor ON event_grid_subscriptions
                          WHEN NEW.name='blocked' BEGIN SELECT RAISE(ABORT,'checkpoint'); END""")
            publish(conn, [order])
            assert {received.get(timeout=5)[0] for _ in range(2)} == {"/blocked", "/healthy"}
            wait_for_ack("healthy", 1, "fault")
            publish(conn, [dict(order, id="next")])
            dest, batch = received.get(timeout=5)
            assert (dest, batch[0]["id"]) == ("/healthy", "next")
            wait_for_ack("healthy", 2, "fault")
            assert db.execute("SELECT cursor FROM event_grid_subscriptions WHERE name='blocked'").fetchone() == (0,)
            db.execute("DROP TRIGGER fail")
            dest, batch = received.get(timeout=5)
            assert (dest, batch[0]["id"]) == ("/blocked", "next")
            wait_for_ack("blocked", 2, "fault")
            assert received.empty()


def read_failure():
    with receiver(False) as url:
        configure(url, "reader")
        with start(*config, "--data-dir", "read") as conn, closing(sqlite3.connect("read/blob.sqlite")) as db:
            publish(conn, [order, dict(order, id="next")])
            assert received.get(timeout=5)[1][0]["id"] == "one"
            # Interrupt the next read while the first notification is awaiting its HTTP response.
            db.execute("ALTER TABLE event_grid_events RENAME TO unavailable")
            resume_read.set()
            wait_for_ack("reader", 1, "read")
            db.execute("ALTER TABLE unavailable RENAME TO event_grid_events")
            assert received.get(timeout=5)[1][0]["id"] == "next"
            wait_for_ack("reader", 2, "read")


def retry_policy():
    with receiver(False) as url:
        configure(url, "policy")
        with start(*config, "--data-dir", "policy") as conn:
            permanent = [400, 401, 403, 413]
            publish(conn, [dict(order, id=str(code)) for code in permanent + [429, 204]])
            for code in permanent:
                assert attempts.get(timeout=5)[:2] == (code, 1)
            retries = [attempts.get(timeout=6) for _ in range(4)]
            assert [(code, n) for code, n, _ in retries] == [(429, n) for n in range(1, 5)]
            for prev, cur, delay in zip(retries, retries[1:], (1, 2, 4)):
                assert cur[2] - prev[2] >= delay - .1
            assert attempts.get(timeout=5)[:2] == (204, 1)
            wait_for_ack("policy", 6, "policy")


def port_reuse():
    with ExitStack() as original:
        url = original.enter_context(receiver(False))
        port = int(url.rsplit(":", 1)[1])
        configure(url, "reused")
        with start(*config, "--data-dir", "reuse") as conn:
            publish(conn, [order])
            assert received.get(timeout=5)[0] == "/reused"
            wait_for_ack("reused", 1, "reuse")
            original.close()
            with receiver(False, port):
                replacement.set()
                time.sleep(5.2)
                publish(conn, [dict(order, id="private")])
                assert challenged.wait(2) and received.empty()


failed = Event()
with tempfile.TemporaryDirectory() as tmp, chdir(tmp):
    certificate()
    order = dict(id="one", eventType="Created", subject="/orders", eventTime="2026-01-01T00:00:00Z",
                 data={"n": 1234567890123456789012345})
    alert = dict(id="alert", type="High", source="/alerts", specversion="1.0")
    grid = dict(name="orders", key="orders-key", schema="EventGrid")
    path = Path("topics.json")
    checkpoint_failure()
    read_failure()
    retry_policy()
    port_reuse()
    path.write_text(json.dumps([grid]))
    with start(*config) as conn:
        publish(conn, [dict(order, id="historical")])
    with receiver(False) as http, receiver(True) as https:
        grid["subscriptions"] = [dict(name=n, endpoint=http+"/"+n) for n in ("fast", "slow", "redirect", "wrong")]
        cloud = dict(name="alerts", key="alerts-key", schema="CloudEvent",
                     subscriptions=[dict(name=n, endpoint=https+"/"+n) for n in ("cloud", "denied", "no-rate")])
        path.write_text(json.dumps([grid, cloud]))
        ca = ["--event-grid-webhook-ca", "ca.pem"]
        with start(*config, *ca) as conn:
            publish(conn, [order, dict(order, id="two")])
            publish(conn, [alert], "alerts-key", "application/cloudevents-batch+json")
            assert denied.wait(5) and redirected.wait(5)
            assert wrong_code.wait(5) and missing_rate.wait(5)
            messages = [received.get(timeout=5) for _ in range(3)]
            assert [msg for dest, msg in messages if dest == "/cloud"] == [alert]
            orders = [msg[0] for dest, msg in messages if dest == "/fast"]
            assert [e["id"] for e in orders] == ["one", "two"]
            assert orders[0]["data"] == order["data"] and orders[0]["topic"].endswith("/topics/orders")
            wait_for_ack("fast", 3)
            wait_for_ack("cloud", 4)
            release.set()
            assert failed.wait(5)
            assert received.empty()
        offline.clear()
        with start(*config, *ca):
            for event in orders:
                assert received.get(timeout=5) == ("/slow", [event])
            wait_for_ack("slow", 3)
        path.unlink()
        with start(*ca) as conn:
            publish(conn, [alert], "alerts-key", "application/cloudevents-batch+json")
            assert received.get(timeout=5) == ("/cloud", alert)
            wait_for_ack("cloud", 5)
            failed.clear()
            offline.set()
            publish(conn, [dict(order, id="three")])
            assert failed.wait(5)
            dest, batch = received.get(timeout=5)
            assert dest == "/fast" and batch[0]["id"] == "three"
            offline.clear()
            assert received.get(timeout=6) == ("/slow", batch)
            wait_for_ack("slow", 6)
            assert received.empty()
        for bad in ("http://example.com/events", "http://127.0.0.1@other.test/events",
                    "http://127.0.0.1:80/path#fragment"):
            grid["subscriptions"] = [dict(name="bad", endpoint=bad)]
            path.write_text(json.dumps([grid]))
            result = subprocess.run([*args, *ca, *config], capture_output=True, timeout=5)
            assert result.returncode == 1 and bad.encode() not in result.stderr
        print("Event Grid webhooks: validation, isolation, fan-out, recovery and loopback checks passed")
        if "--sdk" in sys.argv:
            root = str(Path("ca.pem").resolve())
            for schema in ("EventGrid", "CloudEvent"):
                os.environ["PROBE_SCHEMA"] = schema
                topic = dict(grid, schema=schema, key="local-key",
                             subscriptions=[dict(name="sdk", endpoint=https + "/sdk")])
                path.write_text(json.dumps([topic]))
                with start(*config, *ca, "--data-dir", schema) as conn, chdir(work):
                    run(str(conn.port), root)
                    batches = [received.get(timeout=5) for _ in range(12)]
                    assert all(dest == "/sdk" for dest, _ in batches)
                    data = [(body[0] if schema == "EventGrid" else body)["data"] for _, body in batches]
                    for sdk in ("python", "javascript", "dotnet"):
                        assert [d["n"] for d in data if d["sdk"] == sdk] == [1, 2, 3]
                    print(f"{schema}: SDK → HTTPS webhook passed")
