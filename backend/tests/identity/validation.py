"""Release measurements and optional real-time expiry. Use the identity SDK environment."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import chdir, closing
from http.client import HTTPSConnection
import json
import os
from pathlib import Path
import ssl
from statistics import median, quantiles
import subprocess
import tempfile
from threading import Barrier
from time import monotonic, sleep
from urllib.parse import urlencode, urlsplit

VAULT = ("AZEMU_VAULT", "vault.azure.net", "/secrets/sample?api-version=7.4")
CONFIG = ("AZEMU_CONFIG", "appconfig.azure.com", "/kv/sample?api-version=1.0")


def issue(conn, app, domain):
    body = urlencode(dict(grant_type="client_credentials", client_id=app["client_id"],
                          client_secret=app["client_secret"], scope=f"https://{domain}/.default"))
    conn.request("POST", f"/{app['tenant_id']}/oauth2/v2.0/token", body,
                 {"Content-Type": "application/x-www-form-urlencoded"})
    with conn.getresponse() as response:
        assert response.status == 200, response.status
        result = json.load(response)
        assert result["expires_in"] == 300
        return result["access_token"]


def access(conn, path, token, expected=200, method="GET"):
    body = b'{"value":"original"}' if method == "PUT" else None
    conn.request(method, path, body, {"Authorization": "Bearer " + token, "Content-Type": "application/json"})
    with conn.getresponse() as response:
        data = response.read()
        assert response.status == expected, (method, path, response.status, expected)
        if expected == 200:
            assert json.loads(data)["value"] == "original"


def measure(label, operation):
    operation()
    samples = []
    for _ in range(100):
        start = monotonic()
        operation()
        samples.append((monotonic() - start) * 1000)
    print(f"{label}: median {median(samples):.3f} ms, p95 {quantiles(samples, n=20)[18]:.3f} ms")


def validate(binary, root, expiry):
    from identity.check import certificate, server

    with chdir(root):
        certificate()
    tls = ssl.create_default_context(cafile=root / "ca.pem")
    create = [binary, "identity", "create-app", "--data-dir", root]
    writer = json.loads(subprocess.check_output(create, timeout=10))
    limited = json.loads(subprocess.check_output([*create, "--vault", "reader"], timeout=10))

    def connect(host):
        return closing(HTTPSConnection(host, context=tls, timeout=10))

    with server(binary, root) as (port, pid):
        authority = f"127.0.0.1:{port}"
        cached = []
        with connect(authority) as auth:
            measure("Issue Vault JWT", lambda: issue(auth, writer, VAULT[1]))
            for env, domain, path in (VAULT, CONFIG):
                host = urlsplit(os.environ[env]).netloc
                token = issue(auth, writer, domain)
                cached.append((host, domain, path, token))
                with connect(host) as service:
                    access(service, path, token, method="PUT")
                    measure(f"GET {domain}", lambda: access(service, path, token))
        deadline = monotonic() + 301
        barrier = Barrier(8)

        def worker(index):
            host, domain, path, _ = cached[index % 2]
            app = writer if index % 4 < 2 else limited
            status = 403 if app is limited and domain == CONFIG[1] else 200
            with connect(authority) as auth, connect(host) as service:
                barrier.wait(timeout=10)
                for _ in range(25):
                    token = issue(auth, app, domain)
                    access(service, path, token, status)
                    if app is limited:
                        access(service, path, token, 403, "DELETE")

        start = monotonic()
        with ThreadPoolExecutor(max_workers=8) as pool:
            list(pool.map(worker, range(8)))
        print(f"8 clients, 200 issues, 200 reads, 100 denied deletes: {monotonic()-start:.3f} s")
        print(f"Post-load server PID: {pid}", flush=True)

        subprocess.run([binary, "identity", "set-roles", writer["client_id"], "--data-dir", root,
                        "--vault", "none", "--app-config", "reader"], check=True, timeout=10)
        for host, domain, path, token in cached:
            with connect(host) as service, connect(authority) as auth:
                access(service, path, token)
                fresh = issue(auth, writer, domain)
                access(service, path, fresh, 403 if domain == VAULT[1] else 200)
                access(service, path, fresh, 403, "DELETE")

        if expiry:
            sleep(max(0, deadline - monotonic()))
            for host, domain, path, token in cached:
                with connect(host) as service, connect(authority) as auth:
                    access(service, path, token, 401)
                    fresh = issue(auth, writer, domain)
                    access(service, path, fresh, 403 if domain == VAULT[1] else 200)
            print("Expired JWTs rejected; fresh credentials enforce the updated roles")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--expiry", action="store_true", help="Wait for the real five-minute token lifetime")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as directory:
        validate(args.binary.resolve(), Path(directory), args.expiry)
