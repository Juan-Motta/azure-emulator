"""Exercise eight services together on disposable state. Run from backend/."""
import argparse
from base64 import b64encode
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, chdir, closing, contextmanager
from email.utils import formatdate
from hashlib import sha256
import hmac
from http.client import HTTPConnection, HTTPSConnection
import json
from pathlib import Path
import ssl
from statistics import median, quantiles
from subprocess import PIPE, Popen, check_output
from tempfile import TemporaryDirectory
from time import perf_counter
from urllib.parse import urlsplit
from xml.etree import ElementTree

from config.probe import certificate
from portal import BINARY, PORTAL
from rest import request
from table_rest import send

N = 25
GRID = "/api/eventgrid?topic=orders"
BUS = "/api/servicebus?kind=queue&name=orders"
DB = "/api/cosmos/dbs"
COLLS = DB + "/Store/colls"
DOCS = COLLS + "/Orders/docs"
PK = {**PORTAL, "x-ms-documentdb-partitionkey": '["west"]'}


@contextmanager
def server(root, app, topics=None):
    args = [BINARY, "start", "--output", "json", "--data-dir", root / "state", "--portal",
            "--tls-cert", root / "server.pem", "--tls-key", root / "server.key"]
    for flag in ("port", "queue-port", "table-port", "portal-port", "app-config-port",
                 "vault-port", "cosmos-port", "service-bus-port", "event-grid-port"):
        args.extend(["--" + flag, "0"])
    if topics:
        args.extend(["--event-grid-topics", topics])
    if app:
        args.extend(["--identity-port", "0"])
    tls = ssl.create_default_context(cafile=str(root / "ca.pem"))
    with Popen(args, stdout=PIPE, text=True) as process, ExitStack() as stack:
        stack.callback(process.terminate)
        urls = json.loads(process.stdout.readline())
        bus_url = urls["serviceBus"]
        assert bus_url.startswith("sb://127.0.0.1:"), bus_url

        def connect(name):
            endpoint = urlsplit(urls[name])
            assert endpoint.hostname == "127.0.0.1", urls
            conn = (HTTPSConnection(endpoint.netloc, context=tls, timeout=10)
                    if endpoint.scheme == "https" else HTTPConnection(endpoint.netloc, timeout=10))
            return stack.enter_context(closing(conn))

        portal, config, vault = connect("portal"), connect("appConfig"), connect("vault")
        if app:
            from identity.validation import issue

            authority = urlsplit(urls["identity"])
            assert authority.scheme == "https" and authority.hostname == "127.0.0.1"
            with closing(HTTPSConnection(authority.netloc, context=tls, timeout=10)) as auth:
                config.token = issue(auth, app, "appconfig.azure.com")
                vault.token = issue(auth, app, "vault.azure.net")
        info = call(portal, "GET", "/api/config")
        assert info["cosmos"] == urls["cosmos"] and info["servicebus"] == bus_url
        assert info["eventgrid"] == urls["eventGrid"]
        # The Cosmos and Service Bus workers need independent portal connections.
        yield (connect("blob"), connect("queue"), connect("table"), portal, config, vault,
               connect("portal"), connect("eventGrid"))


def call(conn, method, path, value=None, headers=PORTAL):
    body = json.dumps(value).encode() if value is not None else b""
    if hasattr(conn, "token"):
        headers = {"Authorization": "Bearer " + conn.token}
    elif path.startswith("/kv/"):
        date = formatdate(usegmt=True)
        digest = b64encode(sha256(body).digest()).decode()
        signed = f"{method}\n{path}\n{date};{conn.host}:{conn.port};{digest}"
        sig = b64encode(hmac.digest(b"local", signed.encode(), "sha256")).decode()
        headers = {"x-ms-date": date, "x-ms-content-sha256": digest,
                   "Authorization": "HMAC-SHA256 Credential=local&SignedHeaders="
                                    "x-ms-date;host;x-ms-content-sha256&Signature=" + sig}
    elif path.startswith("/secrets/"):
        headers = {"Authorization": "Bearer local-token"}
    conn.request(method, path, body, {"Content-Type": "application/json", **headers})
    response = conn.getresponse()
    data = response.read()
    assert response.status in (200, 201), (path, response.status, data[:200])
    return json.loads(data)


def validate(root, app=None):
    topics = root / "topics.json"
    topics.write_text(json.dumps([dict(name="orders", schema="EventGrid", key="orders-key")]))
    with server(root, app, topics) as (blob, queue, table, portal, config, vault, bus, grid):
        assert request(blob, "PUT", "?restype=container")[0] == 201
        assert request(queue, "PUT", "")[0] == 201
        assert send(table, "POST", "Tables", {"TableName": "Orders"})[0] == 201
        db = call(portal, "POST", DB, {"id": "Store"})
        container = call(portal, "POST", COLLS, {"id": "Orders", "partitionKey": {"paths": ["/tenant"]}},
                         {**PORTAL, "X-Azemu-Parent-Rid": db["_rid"]})
        create = {**PK, "X-Azemu-Parent-Rid": container["_rid"]}

        target = BUS + "&id=" + call(bus, "GET", BUS)["id"]

        def write(service):
            for i in range(N):
                key = str(i)
                if service is blob:
                    assert request(blob, "PUT", "/" + key, key.encode() * 1024)[0] == 201
                elif service is queue:
                    msg = f"<QueueMessage><MessageText>{key}</MessageText></QueueMessage>"
                    assert request(queue, "POST", "/messages", msg.encode())[0] == 201
                elif service is table:
                    assert send(table, "POST", "Orders", {"PartitionKey": "west", "RowKey": key})[0] == 201
                elif service is portal:
                    call(portal, "POST", DOCS, {"id": key, "tenant": "west", "n": i}, create)
                elif service is config:
                    call(config, "PUT", f"/kv/k{key}?api-version=1.0", {"value": key})
                elif service is vault:
                    call(vault, "PUT", f"/secrets/s{key}?api-version=7.4", {"value": key})
                elif service is grid:
                    event = dict(id=key, subject="/orders", eventType="Created",
                                 eventTime="2026-01-01T00:00:00Z", data={"n": i})
                    grid.request("POST", "/api/events?api-version=2018-01-01", json.dumps([event]),
                                 {"Content-Type": "application/json", "aeg-sas-key": "orders-key"})
                    with grid.getresponse() as response:
                        assert response.status == 200 and not response.read()
                else:
                    bus.request("POST", target, key.encode(), PORTAL)
                    with bus.getresponse() as response:
                        assert response.status == 204 and not response.read()

        services = [blob, queue, table, portal, config, vault, bus, grid]
        start = perf_counter()
        with ThreadPoolExecutor(max_workers=len(services)) as pool:
            list(pool.map(write, services))
        print(f"{len(services)*N} mixed writes: {(perf_counter()-start)*1000:.1f} ms")
        original = call(portal, "GET", DOCS + "/0", headers=PK)

    # Restart without the topic file: both the topic and its events must persist.
    with server(root, app) as (blob, queue, table, portal, config, vault, bus, _):
        status, xml, _ = request(queue, "GET", f"/messages?peekonly=true&numofmessages={N}")
        assert status == 200
        assert sorted(int(t.text) for t in ElementTree.fromstring(xml).iter("MessageText")) == list(range(N))
        for i in range(N):
            key = str(i)
            assert request(blob, "GET", "/" + key)[:2] == (200, key.encode() * 1024)
            assert send(table, "GET", f"Orders(PartitionKey='west',RowKey='{key}')")[1]["RowKey"] == key
            assert call(config, "GET", f"/kv/k{key}?api-version=1.0")["value"] == key
            assert call(vault, "GET", f"/secrets/s{key}?api-version=7.4")["value"] == key
            assert call(portal, "GET", DOCS + "/" + key, headers=PK)["n"] == i
        assert call(portal, "GET", DOCS + "/0", headers=PK) == original
        page = call(bus, "GET", BUS)
        assert page["next"] is None and [item["body"] for item in page["items"]] == list(map(str, range(N)))
        history = call(portal, "GET", GRID)
        assert history["next"] is None
        assert [item["id"] for item in history["items"]] == [str(i) for i in reversed(range(N))]
        for item in history["items"]:
            event = call(portal, "GET", GRID + "&sequence=" + item["sequence"])
            assert event["id"] == item["id"] and event["data"]["n"] == int(item["id"])
        print("All eight services and Cosmos metadata survived restart")

        for name, operation in [
            ("point", lambda: call(portal, "GET", DOCS + "/0", headers=PK)["n"]),
            ("SQL", lambda: call(portal, "POST", DOCS, {"query": "SELECT VALUE c.n FROM c WHERE c.n = 0"},
                                 {**PK, "Content-Type": "application/query+json",
                                  "x-ms-documentdb-isquery": "true"})["Documents"]),
        ]:
            times = []
            for _ in range(101):
                start = perf_counter()
                result = operation()
                times.append((perf_counter() - start) * 1000)
                assert result == (0 if name == "point" else [0])
            samples = times[1:]
            print(f"{name}: median {median(samples):.3f} ms, p95 {quantiles(samples, n=20)[18]:.3f} ms")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--identity", action="store_true", help="Use local JWTs for both configuration services")
    args = parser.parse_args()
    with TemporaryDirectory() as tmp:
        root = Path(tmp)
        with chdir(root):
            certificate()
        app = None
        if args.identity:
            app = json.loads(check_output([BINARY, "identity", "create-app", "--data-dir", root / "state"], timeout=10))
        validate(root, app)
