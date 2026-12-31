"""Check the real Event Grid listener with Python stdlib and OpenSSL."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import chdir, closing, contextmanager
import http.client
import json
import os
from pathlib import Path
import sqlite3
import ssl
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "config"))
from probe import certificate, run


binary = Path(sys.argv[1]).resolve()
args = [binary, "start", "--port", "0", "--output", "json", "--event-grid-port", "0",
        "--tls-cert", "server.pem", "--tls-key", "server.key"]
topics = ["--event-grid-topics", "topics.json"]
grid = {"name": "orders", "schema": "EventGrid", "key": "orders-key"}
cloud = {"name": "alerts", "schema": "CloudEvent", "key": "alerts-key"}
order = dict(id="one", eventType="Order.Created", subject="/orders",
             eventTime="2026-01-01T00:00:00Z", data={"nested": [1, True, "café"]})
alert = dict(id="one", type="Alert", source="/alerts", specversion="1.0")


@contextmanager
def server(*options):
    with subprocess.Popen([*args, *options], stdout=subprocess.PIPE, text=True) as process:
        try:
            endpoints = json.loads(process.stdout.readline())
            assert endpoints["eventGrid"].startswith("https://127.0.0.1:")
            yield endpoints["eventGrid"].split("//")[1]
        finally:
            process.terminate()


def send(host, events, status=200, key="orders-key", path="/api/events", media="application/json"):
    conn = http.client.HTTPSConnection(host, context=context, timeout=5)
    try:
        conn.request("POST", path + "?api-version=2018-01-01", json.dumps(events),
                     {"Content-Type": media, "aeg-sas-key": key})
        result = conn.getresponse()
        assert result.status == status, (result.status, status)
    finally:
        conn.close()


def records(directory=".azemu"):
    with closing(sqlite3.connect(Path(directory) / "blob.sqlite")) as db:
        rows = db.execute("SELECT topic, body FROM event_grid_events ORDER BY sequence").fetchall()
    return [(name, json.loads(body)) for name, body in rows]


def sdk_checks(work):
    for schema in ("EventGrid", "CloudEvent"):
        os.environ["PROBE_SCHEMA"] = schema
        config.write_text(json.dumps([dict(grid, key="local-key", schema=schema)]))
        ca = str(Path("ca.pem").resolve())
        with server(*topics, "--data-dir", schema) as host, chdir(work):
            run(host.split(":")[1], ca)
        data = [event["data"] for _, event in records(schema)]
        for sdk in ("python", "javascript", "dotnet"):
            assert [d["n"] for d in data if d["sdk"] == sdk] == [1, 2, 3]
        assert len(data) == 12  # 9 SDK events and three valid REST variants
        print(f"{schema}: all three SDKs verified in SQLite")


work = Path.cwd()
with tempfile.TemporaryDirectory() as directory:
    os.chdir(directory)
    try:
        certificate()
        context = ssl.create_default_context(cafile="ca.pem")
        config = Path("topics.json")
        config.write_text(json.dumps([grid, cloud]))
        second = dict(order, id="two")
        with server(*topics) as host:
            send(host, [order, second], path="/topics/orders/api/events")
            send(host, [alert], key="alerts-key", media="application/cloudevents-batch+json")
            send(host, [dict(alert, data_base64="!")], 400, key="alerts-key",
                 media="application/cloudevents-batch+json")
            send(host, [order], 401, key="wrong")
            send(host, [order], 401, path="/topics/alerts/api/events")
            send(host, [alert], 400)
            send(host, [order, {}], 400)
            send(host, [], 400)
            send(host, [dict(order, data={"big": "x" * 1048576})], 413)
        expected = [("orders", order), ("orders", second), ("alerts", alert)]
        assert records() == expected
        config.write_text(json.dumps([dict(grid, name="other")]))
        failed = subprocess.run([*args, *topics], capture_output=True, timeout=10)
        assert failed.returncode == 1 and b"orders-key" not in failed.stderr
        assert records() == expected
        config.write_text(json.dumps([grid, cloud]))
        with server(*topics):
            assert records() == expected
        config.write_text(json.dumps([dict(grid, name="new", key="new-key"),
                                      dict(grid, key="changed-key")]))
        failed = subprocess.run([*args, *topics], capture_output=True, timeout=10)
        assert failed.returncode and b"changed-key" not in failed.stderr
        config.unlink()
        with server() as host:
            send(host, [order], 401, key="new-key")
            send(host, [order])
        assert records() == expected + [("orders", order)]
        with server() as host, ThreadPoolExecutor(4) as pool:
            def publish(i):
                send(host, [dict(order, id=f"{i}-a"), dict(order, id=f"{i}-b")])

            list(pool.map(publish, range(8)))
        ids = [event["id"] for _, event in records()[4:]]
        assert sorted(zip(ids[::2], ids[1::2])) == [(f"{i}-a", f"{i}-b") for i in range(8)]
        print("Event Grid: both schemas, isolation, batch atomicity, limits and restart passed")
        if "--sdk" in sys.argv:
            sdk_checks(work)
    finally:
        os.chdir(work)
