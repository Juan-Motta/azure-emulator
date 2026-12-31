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
from time import perf_counter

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
alert = dict(id="one", type="Alert", source="/alerts", specversion="1.0",
             dataschema="urn:example:alert", datacontenttype="application/json; charset=utf-8",
             subject=None)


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
        body = events if isinstance(events, bytes) else json.dumps(events)
        conn.request("POST", path + "?api-version=2018-01-01", body,
                     {"Content-Type": media, "aeg-sas-key": key})
        result = conn.getresponse()
        assert result.status == status, (result.status, status)
    finally:
        conn.close()


def records(directory=".azemu"):
    with closing(sqlite3.connect(Path(directory) / "blob.sqlite")) as db:
        rows = db.execute("SELECT topic, body FROM event_grid_events ORDER BY sequence").fetchall()
    return [(name, json.loads(body)) for name, body in rows]


def envelope_checks(host):
    headers = dict(key="alerts-key", media="application/cloudevents-batch+json")
    # Preserve duplicate names, including aliases encoded with JSON escapes.
    duplicate = json.dumps(alert).replace('"1.0"', '"0.3", "specversion":"1.0"')
    send(host, f'[{json.dumps(alert)},{duplicate}]'.encode(), 400, **headers)
    duplicate = json.dumps(order).replace('"one"', r'"old", "\u0069d":"one"')
    send(host, f'[{duplicate}]'.encode(), 400)
    for invalid in (dict(source="bad path"), dict(source="/bad%zz"), dict(dataschema=1),
                    dict(dataschema="/relative"), dict(datacontenttype=False),
                    dict(datacontenttype="not a media type"), dict(subject="")):
        send(host, [alert, dict(alert, **invalid)], 400, **headers)
    send(host, [dict(order, dataVersion=1)], 400)
    send(host, [dict(order, eventTime="invalid")], 400)


def large_batch(host):
    batch = [dict(order, id=str(i), data={"n": 1234567890123456789012345, "s": "x" * 800})
             for i in range(1000)]
    body = json.dumps(batch).encode()
    start = perf_counter()
    send(host, body)
    elapsed = perf_counter() - start
    assert records()[-len(batch):] == [("orders", event) for event in batch]
    print(f"HTTPS: {len(batch)} events, {len(body)} bytes, {elapsed * 1000:.1f} ms")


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
        relative = dict(alert, id="two", source="?id=2", dataschema="https://[::1]:443/v#schema")
        with server(*topics) as host:
            envelope_checks(host)
            send(host, [order, second], path="/topics/orders/api/events")
            send(host, [alert, relative], key="alerts-key", media="application/cloudevents-batch+json")
            send(host, [dict(alert, data_base64="!")], 400, key="alerts-key",
                 media="application/cloudevents-batch+json")
            send(host, [order], 401, key="wrong")
            send(host, [order], 401, path="/topics/alerts/api/events")
            send(host, [alert], 400)
            send(host, [order, {}], 400)
            send(host, [], 400)
            send(host, [dict(order, data={"big": "x" * 1048576})], 413)
        expected = [("orders", order), ("orders", second), ("alerts", alert), ("alerts", relative)]
        assert records() == expected
        config.write_text(json.dumps([dict(grid, name="other")]))
        failed = subprocess.run([*args, *topics], capture_output=True, timeout=10)
        assert failed.returncode == 1 and b"orders-key" not in failed.stderr
        assert records() == expected
        config.write_text(json.dumps([grid, cloud]))
        with server(*topics):
            assert records() == expected
        # Fail during the second insert, after both events passed validation.
        with closing(sqlite3.connect(".azemu/blob.sqlite")) as db:
            db.execute("""CREATE TRIGGER reject_second BEFORE INSERT ON event_grid_events
                          WHEN json_extract(NEW.body, '$.id') = 'two'
                          BEGIN SELECT RAISE(ABORT, 'test failure'); END""")
            try:
                with server() as host:
                    send(host, [order, second], 500)
                assert records() == expected
            finally:
                db.execute("DROP TRIGGER reject_second")
        config.write_text(json.dumps([dict(grid, name="new", key="new-key"),
                                      dict(grid, key="changed-key")]))
        failed = subprocess.run([*args, *topics], capture_output=True, timeout=10)
        assert failed.returncode and b"changed-key" not in failed.stderr
        config.unlink()
        with server() as host:
            send(host, [order], 401, key="new-key")
            send(host, [order])
        expected.append(("orders", order))
        assert records() == expected
        with server() as host, ThreadPoolExecutor(4) as pool:
            def publish(i):
                send(host, [dict(order, id=f"{i}-a"), dict(order, id=f"{i}-b")])

            list(pool.map(publish, range(8)))
        ids = [event["id"] for _, event in records()[len(expected):]]
        assert len(ids) == 16
        assert sorted(zip(ids[::2], ids[1::2])) == [(f"{i}-a", f"{i}-b") for i in range(8)]
        with server() as host:
            large_batch(host)
            headers = dict(key="alerts-key", media="application/cloudevents-batch+json")
            batch = [dict(id=str(i), type="Alert", source="/alerts", specversion="1.0") for i in range(5000)]
            before = records()
            send(host, batch + [alert], 400, **headers)
            assert records() == before
            send(host, batch, **headers)
            assert records() == before + [("alerts", event) for event in batch]
        print("Event Grid: both schemas, isolation, batch atomicity, limits and restart passed")
        if "--sdk" in sys.argv:
            sdk_checks(work)
    finally:
        os.chdir(work)
