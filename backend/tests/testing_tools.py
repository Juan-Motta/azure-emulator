"""Run four isolated copies of the same seven-service test from backend/."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import chdir, closing
from http.client import HTTPSConnection
import json
import os
from pathlib import Path
import ssl
import subprocess
import sys
from tempfile import TemporaryDirectory
from urllib.parse import urlsplit

from config.probe import certificate
from ephemeral import BINARY, TEMPLATE
from fixtures import connect
from integrated import BUS, DOCS, PK, call
from rest import request
from table_rest import send


def check(marker):
    urls = json.loads(os.environ["AZEMU_ENDPOINTS"])
    assert set(urls) == {"blob", "queue", "table", "appConfig", "vault", "cosmos", "serviceBus", "portal"}
    with connect(urls, "blob") as client:
        for status in (503, 503, 200):
            code, data, _ = request(client, "GET", "/hello.txt", resource="documents")
            assert code == status
        assert data.decode() == marker
    with connect(urls, "queue") as client:
        assert request(client, "GET", "/messages", resource="orders")[0] == 503
        assert b"order-001" in request(client, "GET", "/messages", resource="orders")[1]
    with connect(urls, "table") as client:
        item = "Customers(PartitionKey='customers',RowKey='001')"
        assert send(client, "GET", item)[0] == 503
        assert send(client, "GET", item)[1]["name"] == "John"
    tls = ssl.create_default_context(cafile="ca.pem")
    with closing(HTTPSConnection(urlsplit(urls["appConfig"]).netloc, context=tls, timeout=5)) as client:
        ref = call(client, "GET", "/kv/Shop%3APassword?api-version=1.0")
        assert json.loads(ref["value"])["uri"] == urls["vault"] + "/secrets/shop-password"
    with closing(HTTPSConnection(urlsplit(urls["vault"]).netloc, context=tls, timeout=5)) as client:
        assert call(client, "GET", "/secrets/shop-password?api-version=7.4")["value"] == marker
    with connect(urls, "portal") as client:
        assert call(client, "GET", DOCS + "/order-1", headers=PK)["total"] == 42
        assert call(client, "GET", BUS)["items"][0]["body"] == marker


def run(root, index):
    marker = f"instance-{index}"
    data = {}
    for name in ("fixtures", "config-fixtures", "cosmos-fixtures", "service-bus-fixtures"):
        data.update(json.loads(TEMPLATE.with_name(name + ".json").read_text()))
    data["blob"]["documents"]["hello.txt"]["content"] = marker
    data["vault"][0]["value"] = marker
    data["serviceBus"]["queues"]["orders"][0] = marker
    path = root / f"{marker}.json"
    path.write_text(json.dumps(data))
    subprocess.run([
        BINARY, "start", "--ephemeral", "--template", TEMPLATE, "--fixtures", path, "--portal",
        "--app-config-port", "0", "--vault-port", "0", "--cosmos-port", "0",
        "--tls-cert", "server.pem", "--tls-key", "server.key",
        "--fail-blob", "2", "--fail-queue", "1", "--fail-table", "1",
        "--run", sys.executable, "-B", Path(__file__).resolve(), marker,
    ], cwd=root, check=True, timeout=30, env=dict(os.environ, TMPDIR=str(root), TEMP=str(root), TMP=str(root)))


if __name__ == "__main__":
    if len(sys.argv) == 2:
        check(sys.argv[1])
    else:
        with TemporaryDirectory() as directory:
            root = Path(directory)
            with chdir(root):
                certificate()
            with ThreadPoolExecutor(max_workers=4) as pool:
                list(pool.map(lambda i: run(root, i), range(4)))
            assert not list(root.glob("azemu-*")) and not (root / ".azemu").exists()
            print("Four isolated seven-service runs passed")
