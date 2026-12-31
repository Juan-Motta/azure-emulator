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
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from rest import request, server, signed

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
disconnected = Event()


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
            if self.path in ("/drop", "/recover") and disconnected.is_set():
                if self.path == "/recover":
                    disconnected.clear()
                    attempts.put("denied")
                self.send_response(503)
                self.end_headers()
                return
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
        if self.path == "/recover":
            attempts.put((body[0]["id"], self.headers["aeg-delivery-count"]))
        else:
            received.put((self.path, body))
        if (self.path in ("/drop", "/recover") and body[0]["id"] == "one"
                and self.headers["aeg-delivery-count"] == "1"):
            disconnected.set()
            self.close_connection = True
            return
        if self.path == "/reader":
            assert resume_read.wait(5)
        self.send_response(400 if self.path == "/reject" else 204)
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


def wait_for_ack(name, sequence, directory=".azemu", topic=None):
    for _ in range(100):
        with closing(sqlite3.connect(Path(directory) / "blob.sqlite")) as db:
            row = db.execute("SELECT cursor FROM event_grid_subscriptions WHERE name=? AND (? IS NULL OR topic=?)",
                             (name, topic, topic)).fetchone()
        if row == (sequence,):
            return
        time.sleep(.05)
    raise AssertionError((name, row))


def configure(url, *names):
    hooks = [dict(name=name, endpoint=f"{url}/{name}") for name in names]
    path.write_text(json.dumps([dict(grid, subscriptions=hooks)]))


template = ["--template", Path(__file__).resolve().parents[2] / "examples/template.json"]


def legacy_subscription():
    with receiver(False) as url:
        configure(url, "legacy")
        options = ["--data-dir", "legacy"]
        with start(*options, *config) as conn:
            publish(conn, [order])
            assert received.get(timeout=5)[0] == "/legacy"
            wait_for_ack("legacy", 1, "legacy")
        with closing(sqlite3.connect("legacy/blob.sqlite")) as db:
            db.executescript("""
                ALTER TABLE event_grid_subscriptions DROP COLUMN filter;
                ALTER TABLE event_grid_subscriptions DROP COLUMN dead_letter_container;
            """)
        with start(*options, *config) as conn:
            publish(conn, [dict(order, id="after")])
            assert received.get(timeout=5)[1][0]["id"] == "after"
            wait_for_ack("legacy", 2, "legacy")


def filters_and_dead_letters():
    with receiver(False) as url:
        options = ["--data-dir", "filtered"]
        hook = dict(name="reject", endpoint=url+"/reject", deadLetterContainer="documents",
                    filter=dict(includedEventTypes=["Created", "Updated"],
                                subjectBeginsWith="/ORD", subjectEndsWith="ERS"))
        strict = dict(name="strict", endpoint=url+"/strict",
                      filter=dict(subjectBeginsWith="/ORD", isSubjectCaseSensitive=True))
        cloud = dict(name="alerts", key="alerts-key", schema="CloudEvent",
                     subscriptions=[dict(hook, filter=dict(includedEventTypes=["High"], subjectEndsWith=".txt"))])
        path.write_text(json.dumps([dict(grid, subscriptions=[hook, strict]), cloud]))
        assert subprocess.run([*args, *options, *config], capture_output=True, timeout=5).returncode == 1
        with start(*options, *template, *config) as conn:
            publish(conn, [dict(order, eventType="Deleted"), dict(order, subject="/other"),
                           dict(order, subject="/orders/2"), order])
            dest, batch = received.get(timeout=5)
            assert dest == "/reject" and batch[0]["id"] == "one" and batch[0]["eventType"] == "Created"
            wait_for_ack("strict", 4, "filtered")
            wait_for_ack("reject", 4, "filtered", "orders")
        with start(*options, *config) as conn:
            publish(conn, [dict(order, subject="/ORD/new")])
            assert received.get(timeout=5)[0] == "/strict"
            wait_for_ack("strict", 5, "filtered")
            wait_for_ack("reject", 5, "filtered", "orders")
        with start(*options) as conn, closing(sqlite3.connect("filtered/blob.sqlite")) as db:
            db.execute("CREATE TRIGGER fail BEFORE INSERT ON blobs BEGIN SELECT RAISE(ABORT,'blob'); END")
            match = dict(alert, subject="a.txt")
            publish(conn, [alert, match], "alerts-key", "application/cloudevents-batch+json")
            assert received.get(timeout=5) == ("/reject", match)
            time.sleep(.25)
            assert db.execute("SELECT cursor FROM event_grid_subscriptions WHERE topic='alerts'").fetchone() == (6,)
            db.execute("DROP TRIGGER fail")
            wait_for_ack("reject", 7, "filtered", "alerts")
            rows = db.execute("SELECT name,data FROM blobs WHERE container='documents' ORDER BY name").fetchall()
            assert len(rows) == 2 and received.empty()
            assert rows[0][0].startswith("alerts/reject/") and rows[1][0].startswith("orders/reject/")
            ce, eg = (json.loads(data)[0] for _, data in rows)
            assert ce["deliveryattempts"] == 1 and ce["id"] == "alert"
            assert eg["deliveryAttempts"] == 1 and eg["data"] == order["data"]
            assert eg["lastDeliveryOutcome"] == "BadRequest"
        os.environ["AZEMU_BIN"] = str(binary)
        with server("filtered") as client:
            for name, data in rows:
                resource, headers = signed("GET", "/" + name, resource="documents")
                client.request("GET", resource, headers=headers)
                response = client.getresponse()
                assert response.status == 200 and response.getheader("Content-Type") == "application/json"
                assert response.read() == data
            assert request(client, "DELETE", "?restype=container", resource="documents")[0] == 202
        # Reapply the original subscriptions before Blob Storage can restore their DLQ.
        extra = ["--event-grid-port", "0", "--tls-cert", "server.pem", "--tls-key", "server.key", *config]
        with server("filtered", extra=extra) as client:
            wait_for_ack("reject", 5, "filtered", "orders")
            wait_for_ack("reject", 7, "filtered", "alerts")
            assert request(client, "PUT", "?restype=container", resource="documents")[0] == 201
        with start(*options, *config) as conn:
            publish(conn, [dict(order, id="restored")])
            assert received.get(timeout=5)[1][0]["id"] == "restored"
            wait_for_ack("reject", 8, "filtered", "orders")
            with closing(sqlite3.connect("filtered/blob.sqlite")) as db:
                data, = db.execute("SELECT data FROM blobs WHERE container='documents'").fetchone()
                assert json.loads(data)[0]["id"] == "restored"
        hook["filter"] = {}
        path.write_text(json.dumps([dict(grid, subscriptions=[hook])]))
        assert subprocess.run([*args, *options, *config], capture_output=True, timeout=5).returncode == 1

        hook["filter"] = dict(includedEventTypes=["*"], subjectEndsWith="È.TXT")
        path.write_text(json.dumps([dict(grid, subscriptions=[hook])]))
        with start("--data-dir", "unicode", *template, *config) as conn:
            publish(conn, [dict(order, id=str(i), subject=s)
                           for i, s in enumerate(["", ".txt", "àè.txt", "àÈ.txt"])])
            wait_for_ack("reject", 4, "unicode")
            assert received.get_nowait()[1][0]["id"] == "3" and received.empty()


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


def disconnected_receiver():
    with receiver(False) as url:
        hooks = [dict(name=n, endpoint=url+"/"+n, deadLetterContainer="documents")
                 for n in ("drop", "healthy")]
        path.write_text(json.dumps([dict(grid, subscriptions=hooks)]))
        with start(*config, *template, "--data-dir", "drop") as conn, closing(sqlite3.connect("drop/blob.sqlite")) as db:
            publish(conn, [order, dict(order, id="next")])
            messages = [received.get(timeout=5) for _ in range(3)]
            assert [b[0]["id"] for name, b in messages if name == "/healthy"] == ["one", "next"]
            assert [b[0]["id"] for name, b in messages if name == "/drop"] == ["one"]
            wait_for_ack("healthy", 2, "drop")
            for _ in range(240):
                if db.execute("SELECT cursor FROM event_grid_subscriptions WHERE name='drop'").fetchone() == (1,):
                    break
                time.sleep(.05)
            rows = db.execute("SELECT data FROM blobs WHERE container='documents'").fetchall()
            assert len(rows) == 1 and received.empty(), "disconnected delivery did not reach DLQ"
            event = json.loads(rows[0][0])[0]
            assert event["id"] == "one" and event["deliveryAttempts"] == 1
            disconnected.clear()
            dest, batch = received.get(timeout=6)
            assert dest == "/drop" and batch[0]["id"] == "next"
            wait_for_ack("drop", 2, "drop")


def transient_disconnect():
    with receiver(False) as url:
        hook = dict(name="recover", endpoint=url+"/recover", deadLetterContainer="documents",
                    filter=dict(includedEventTypes=["Created"]))
        path.write_text(json.dumps([dict(grid, subscriptions=[hook])]))
        with start(*config, *template, "--data-dir", "recover") as conn:
            publish(conn, [order, dict(order, id="skip", eventType="Deleted"), dict(order, id="two")])
            observed = [attempts.get(timeout=7) for _ in range(4)]
            assert observed == [("one", "1"), "denied", ("one", "2"), ("two", "1")]
            wait_for_ack("recover", 3, "recover")
            with closing(sqlite3.connect("recover/blob.sqlite")) as db:
                assert db.execute("SELECT count(*) FROM blobs").fetchone() == (0,)


def filtered_batch():
    with receiver(False) as url:
        hooks = [dict(name=n, endpoint=url+"/"+n, filter=dict(includedEventTypes=["Created"]))
                 for n in ("east", "west")]
        path.write_text(json.dumps([dict(grid, subscriptions=hooks)]))
        with start(*config, "--data-dir", "batch") as conn, closing(sqlite3.connect("batch/blob.sqlite")) as db:
            db.executescript("""
                CREATE TABLE checkpoints(seq INTEGER);
                CREATE TRIGGER count_updates AFTER UPDATE OF cursor ON event_grid_subscriptions
                    BEGIN INSERT INTO checkpoints VALUES(NEW.cursor); END;
            """)
            events = [dict(order, id=str(i), eventType="Deleted", data="x"*800) for i in range(1000)]
            for i in (63, 64, 514):
                events[i]["eventType"] = "Created"
            started = time.monotonic()
            publish(conn, events)
            messages = [received.get(timeout=8) for _ in range(6)]
            for name in ("east", "west"):
                wait_for_ack(name, 1000, "batch")
                assert [b[0]["id"] for n, b in messages if n == "/"+name] == ["63", "64", "514"]
            writes = db.execute("SELECT count(*) FROM checkpoints").fetchone()[0]
            print(f"Filtered batch: {writes} checkpoints, {time.monotonic()-started:.3f}s")
            assert writes < 100 and received.empty(), writes


def retry_policy():
    with receiver(False) as url:
        path.write_text(json.dumps([dict(grid, subscriptions=[
            dict(name="policy", endpoint=url+"/policy", deadLetterContainer="documents")])]))
        with start(*config, *template, "--data-dir", "policy") as conn:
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
            with closing(sqlite3.connect("policy/blob.sqlite")) as db:
                failures = [json.loads(row[0])[0] for row in db.execute("SELECT data FROM blobs ORDER BY rowid")]
                assert [e["deliveryAttempts"] for e in failures] == [1, 1, 1, 1, 4]
                assert failures[-1]["deadLetterReason"] == "MaxDeliveryAttemptsExceeded"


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
    legacy_subscription()
    disconnected_receiver()
    transient_disconnect()
    filtered_batch()
    filters_and_dead_letters()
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
                             subscriptions=[dict(name="sdk", endpoint=https + "/sdk",
                                                 filter=dict(includedEventTypes=["Order.Created"]))])
                path.write_text(json.dumps([topic]))
                with start(*config, *ca, "--data-dir", schema) as conn, chdir(work):
                    run(str(conn.port), root)
                    batches = [received.get(timeout=5) for _ in range(12)]
                    assert all(dest == "/sdk" for dest, _ in batches)
                    data = [(body[0] if schema == "EventGrid" else body)["data"] for _, body in batches]
                    for sdk in ("python", "javascript", "dotnet"):
                        assert [d["n"] for d in data if d["sdk"] == sdk] == [1, 2, 3]
                    print(f"{schema}: SDK → HTTPS webhook passed")
