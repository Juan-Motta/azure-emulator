"""Run from the prepared SDK directory with backend/tests on PYTHONPATH."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import chdir, closing, contextmanager
from http.client import HTTPSConnection
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import ssl
import subprocess
import sys
import tempfile
from urllib.parse import urlencode, urlsplit

import jwt

from azure.appconfiguration import AzureAppConfigurationClient
from config.probe import certificate, run


def services(ca, vault_token, config_tokens, authority):
    vault = os.environ["AZEMU_VAULT"]
    config = os.environ["AZEMU_CONFIG"]
    ctx = ssl.create_default_context(cafile=ca)

    def read(url, path, token):
        with closing(HTTPSConnection(urlsplit(url).netloc, context=ctx, timeout=5)) as conn:
            headers = {"Authorization": "Bearer " + token} if token else {}
            conn.request("GET", path, headers=headers)
            with conn.getresponse() as res:
                res.read()
                if res.status == 401:
                    challenge = res.getheader("WWW-Authenticate")
                    assert "Bearer" in challenge
                    if url == vault:
                        assert authority in challenge and "https://vault.azure.net" in challenge
                    elif token:
                        assert 'error="invalid_token"' in challenge
                return res.status

    secrets = "/secrets/python?api-version=7.4"
    settings = "/kv/python?api-version=1.0"
    assert read(vault, secrets, vault_token) == 200
    for token in config_tokens:
        assert read(config, settings, token) == 200
        assert read(config, settings, token + "x") == 401
        assert read(vault, secrets, token) == 401
    assert read(config, settings, vault_token) == 401
    for token in ("", "local-token", vault_token + "x"):
        assert read(vault, secrets, token) == 401
        assert read(config, settings, token) == 401

    connection = f"Endpoint={config};Id=local;Secret=bG9jYWw="
    with AzureAppConfigurationClient.from_connection_string(connection, retry_total=0, connection_verify=ca) as client:
        assert client.get_configuration_setting(key="python").value == "setting"


def check(port, ca, app, *, contract=False, scope="https://vault.azure.net/.default", expected_role=None):
    url = f"/{app['tenant_id']}/oauth2/v2.0/token"
    fields = dict(client_id=app["client_id"],
                  client_secret=app["client_secret"], grant_type="client_credentials",
                  scope=scope)
    conn = HTTPSConnection("127.0.0.1", int(port), context=ssl.create_default_context(cafile=ca), timeout=5)

    issuer = f"https://127.0.0.1:{port}/{app['tenant_id']}/v2.0"
    conn.request("GET", f"/{app['tenant_id']}/discovery/v2.0/keys")
    with conn.getresponse() as response:
        assert response.status == 200
        [key] = json.load(response)["keys"]
        assert set(key) == {"alg", "kty", "kid", "use", "n", "e"}
        public = jwt.PyJWK.from_dict(key)

    def post(form, error=None, **headers):
        conn.request("POST", url, urlencode(form, doseq=True),
                     {"Content-Type": "application/x-www-form-urlencoded", **headers})
        with conn.getresponse() as response:
            data = json.load(response)
            assert response.getheader("Cache-Control") == "no-store"
            if error:
                assert response.status == 400 and data.get("error") == error, (response.status, error)
            else:
                assert response.status == 200 and data["token_type"] == "Bearer"
                token = data["access_token"]
                assert jwt.get_unverified_header(token)["kid"] == key["kid"]
                claims = jwt.decode(token, public.key, algorithms=["RS256"], issuer=issuer,
                                    audience=form["scope"].removesuffix("/.default"))
                assert claims["exp"] - claims["iat"] == data["expires_in"] == 300
                assert claims["sub"] == claims["azp"] == form["client_id"]
                assert claims["tid"] == app["tenant_id"]
                if expected_role is not None:
                    assert claims["role"] == expected_role
                return token

    try:
        token = post(fields)
        if not contract:
            return key, token
        config_tokens = [post(dict(fields, scope=f"https://{domain}/.default"))
                         for domain in ("azconfig.io", "appconfig.azure.com")]
        services(ca, token, config_tokens, issuer.removesuffix("/v2.0"))
        post(dict(fields, client_id="00000000-0000-0000-0000-000000000002",
                  client_secret="probe+secret&test"), "invalid_client")
        post(fields, "invalid_request", Authorization="Basic dGVzdDp0ZXN0")
        post(dict(fields, client_assertion="other"), "invalid_request")
        post(dict(fields, client_assertion_type="other"), "invalid_request")
        post(dict(fields, client_id=[fields["client_id"]] * 2), "invalid_request")
        for name in fields:
            missing = fields.copy()
            del missing[name]
            post(missing, "invalid_request")
            post(dict(fields, **{name: ""}), "invalid_request")
        post(dict(fields, grant_type="password"), "unsupported_grant_type")
        post(dict(fields, scope="wrong"), "invalid_scope")
        post(dict(fields, client_secret="wrong"), "invalid_client")
    finally:
        conn.close()
    return key, token


@contextmanager
def server(binary, directory, listen="0"):
    args = [binary, "start", "--port", "0", "--app-config-port", "0", "--vault-port", "0",
            "--identity-port", listen, "--data-dir", directory,
            "--tls-cert", directory / "server.pem", "--tls-key", directory / "server.key"]
    with subprocess.Popen(args, stdout=subprocess.PIPE, text=True) as process:
        try:
            assert process.stdout.readline().startswith("http://127.0.0.1:")
            for name in ("AZEMU_CONFIG", "AZEMU_VAULT"):
                url = process.stdout.readline().strip()
                assert url.startswith("https://127.0.0.1:")
                os.environ[name] = url
            endpoint = urlsplit(process.stdout.readline().strip())
            assert endpoint.scheme == "https" and endpoint.hostname == "127.0.0.1" and endpoint.port
            yield str(endpoint.port), process.pid
        finally:
            process.kill()


def permissions(binary, directory, port, ca, app):
    ctx = ssl.create_default_context(cafile=ca)
    vault = urlsplit(os.environ["AZEMU_VAULT"]).netloc
    config = urlsplit(os.environ["AZEMU_CONFIG"]).netloc
    secret = "/secrets/python?api-version=7.4"
    setting = "/kv/python?api-version=1.0"

    def request(host, path, token, status, method="GET"):
        with closing(HTTPSConnection(host, context=ctx, timeout=5)) as conn:
            conn.request(method, path, headers={"Authorization": "Bearer " + token})
            with conn.getresponse() as res:
                data = res.read()
                assert res.status == status, (host, method, res.status, status)
                if status == 403:
                    assert not res.getheader("WWW-Authenticate")
                    problem = json.loads(data)
                    if host == vault:
                        assert problem["error"]["code"] == "Forbidden"
                    else:
                        assert problem["status"] == 403
                elif status == 200:
                    assert json.loads(data)["value"] == ("secret" if host == vault else "setting")

    def tokens():
        return (check(port, ca, app)[1],
                check(port, ca, app, scope="https://appconfig.azure.com/.default")[1])

    reader, denied = tokens()
    request(vault, secret, reader, 200)
    for method in ("PUT", "DELETE", "PATCH", "POST"):
        request(vault, secret, reader, 403, method)
    request(config, setting, denied, 403)
    request(config, setting, denied, 403, "PUT")
    request(config, setting, reader, 401)
    command = [binary, "identity", "set-roles", "--data-dir", directory,
               "--vault", "none", "--app-config", "reader"]
    unknown = subprocess.run([*command, "unknown"], capture_output=True, timeout=5)
    assert unknown.returncode != 0
    subprocess.run([*command, app["client_id"]], check=True, timeout=5)
    blocked, config_reader = tokens()
    request(vault, secret, blocked, 403)
    request(vault, secret, reader, 200)  # Earlier JWT retains its signed role.
    for method in ("PUT", "DELETE"):
        request(config, setting, config_reader, 403, method)
    request(config, setting, config_reader, 200)
    alias = check(port, ca, app, scope="https://azconfig.io/.default")[1]
    request(config, setting, alias, 403, "DELETE")
    request(config, setting, alias, 200)
    print("RBAC: independent roles, read-only access and role changes passed")


def main(binary, directory):
    with chdir(directory):
        certificate()
    ca = str(directory / "ca.pem")
    start = [binary, "start", "--data-dir", directory, "--port", "0"]
    missing_tls = subprocess.run([*start, "--identity-port", "0"], capture_output=True, timeout=5)
    assert missing_tls.returncode == 2 and b"--tls-cert" in missing_tls.stderr
    with subprocess.Popen(start, stdout=subprocess.PIPE) as blob:
        try:
            assert blob.stdout.readline().startswith(b"http://127.0.0.1:")
            assert not (directory / "identity.sqlite").exists()
        finally:
            blob.terminate()

    create = [binary, "identity", "create-app", "--data-dir", directory]

    def register():
        return json.loads(subprocess.check_output(create, timeout=10))

    # Reproduce a phase 3 database before opening it with the new CLI.
    legacy = dict(tenant_id="00000000-0000-0000-0000-000000000001",
                  client_id="00000000-0000-0000-0000-000000000003", client_secret="fixture")
    path = directory / "identity.sqlite"
    path.touch(mode=0o600)
    with closing(sqlite3.connect(path)) as db:
        db.execute("CREATE TABLE apps(id TEXT PRIMARY KEY NOT NULL, digest BLOB NOT NULL)")
        db.execute("INSERT INTO apps VALUES(?, ?)", (legacy["client_id"], hashlib.sha256(b"fixture").digest()))
        db.commit()

    app = register()
    restricted = json.loads(subprocess.check_output([*create, "--vault", "reader"], timeout=10))
    with ThreadPoolExecutor(max_workers=8) as pool:
        with server(binary, directory) as (port, _):
            key, token = check(port, ca, app)
            registrations = [pool.submit(register) for _ in range(8)]
            apps = [task.result() for task in registrations]
            assert len({a["client_id"] for a in [app, *apps]}) == 9
            issued = list(pool.map(lambda a: check(port, ca, a), apps))
            assert all(k == key for k, _ in issued)
            os.environ.update(AZEMU_CLIENT_ID=app["client_id"], AZEMU_CLIENT_SECRET=app["client_secret"])
            run(port, ca, dotnet=("dotnet", "out/client.dll"))
            check(port, ca, app, contract=True)
            permissions(binary, directory, port, ca, restricted)

        with server(binary, directory, port) as (port, _):
            for principal, roles in [(legacy, ("writer", "writer")), (restricted, ("none", "reader"))]:
                for domain, role in zip(("vault.azure.net", "azconfig.io"), roles, strict=True):
                    check(port, ca, principal, scope=f"https://{domain}/.default", expected_role=role)
            restored, fresh = check(port, ca, app)
            assert restored == key and fresh != token
            jwt.decode(token, jwt.PyJWK.from_dict(restored).key, algorithms=["RS256"],
                       issuer=f"https://127.0.0.1:{port}/{app['tenant_id']}/v2.0",
                       audience="https://vault.azure.net")
            recovered = pool.map(lambda a: check(port, ca, a), apps)
            for (_, old), (current, new) in zip(issued, recovered, strict=True):
                assert current == key and old != new

    with closing(sqlite3.connect(directory / "identity.sqlite")) as db:
        assert db.execute("PRAGMA integrity_check").fetchall() == [("ok",)]
        assert db.execute("SELECT count(*) FROM signing_key").fetchone() == (1,)
    print("HTTPS, RS256, JWKS, concurrent registration and recovery passed")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        main(Path(sys.argv[1]).resolve(), Path(tmp))
