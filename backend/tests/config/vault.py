"""Exercise the local vault with three official SDKs and a fresh SQLite database."""
from contextlib import contextmanager
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from azure.appconfiguration import AzureAppConfigurationClient, SecretReferenceConfigurationSetting
from azure.core.credentials import AccessToken
from azure.core.exceptions import HttpResponseError
from azure.keyvault.secrets import KeyVaultSecretIdentifier, SecretClient

from probe import certificate


class LocalCredential:
    def __init__(self, token="local-token"):
        self.token = token

    def get_token(self, *scopes, **kwargs):
        return AccessToken(self.token, int(time.time()) + 300)


@contextmanager
def vault(binary, root, alongside=False):
    args = [binary, "start", "--port", "0", "--vault-port", "0",
            "--tls-cert", root / "server.pem", "--tls-key", root / "server.key",
            "--data-dir", root / "state"]
    if alongside:
        args.extend(["--app-config-port", "0"])
    with subprocess.Popen(args, stdout=subprocess.PIPE, text=True) as process:
        try:
            assert process.stdout.readline().startswith("http://127.0.0.1:")
            app_url = None
            if alongside:
                app_url = process.stdout.readline().strip()
                assert app_url.startswith("https://127.0.0.1:")
            url = process.stdout.readline().strip()
            assert url.startswith("https://127.0.0.1:"), url
            with SecretClient(url, LocalCredential(), verify_challenge_resource=False,
                              retry_total=0) as client:
                yield client, url, app_url
        finally:
            process.terminate()


@contextmanager
def expect(status):
    try:
        yield
    except HttpResponseError as error:
        assert error.status_code == status, error
    else:
        raise AssertionError(f"Expected HTTP {status}")


def references(app_url, vault_url, client, latest):
    connection = f"Endpoint={app_url};Id=local;Secret=bG9jYWw="
    with AzureAppConfigurationClient.from_connection_string(connection, retry_total=0) as app:
        def resolve(label):
            setting = app.get_configuration_setting(key="Demo:Secret", label=label)
            assert isinstance(setting, SecretReferenceConfigurationSetting)
            secret = KeyVaultSecretIdentifier(setting.secret_id)
            assert secret.vault_url == vault_url
            return client.get_secret(secret.name, secret.version).value

        for label, uri in [("latest", f"{vault_url}/secrets/demo"), ("pinned", latest.id)]:
            app.set_configuration_setting(SecretReferenceConfigurationSetting(
                key="Demo:Secret", secret_id=uri, label=label))
            assert resolve(label) == "two"

        before = app.get_configuration_setting(key="Demo:Secret", label="latest")
        rotated = client.set_secret("demo", "three")
        assert resolve("latest") == "three" and resolve("pinned") == "two"
        client.update_secret_properties("demo", rotated.properties.version, enabled=False)
        with expect(403):
            resolve("latest")
        assert resolve("pinned") == "two"
        after = app.get_configuration_setting(key="Demo:Secret", label="latest")
        assert after.etag == before.etag and after.secret_id == before.secret_id
        client.update_secret_properties("demo", rotated.properties.version, enabled=True)


binary = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    work = Path.cwd()
    os.chdir(root)
    certificate()
    os.chdir(work)
    ca = str(root / "ca.pem")
    os.environ["REQUESTS_CA_BUNDLE"] = ca
    with vault(binary, root) as (client, url, _):
        with SecretClient(url, LocalCredential("wrong"), verify_challenge_resource=False,
                          retry_total=0) as wrong, expect(401):
            wrong.set_secret("demo", "forbidden")
        with expect(404):
            client.get_secret("demo")
        first = client.set_secret("demo", "one").properties.version
        second = client.set_secret("demo", "two", content_type="text/plain").properties.version
        assert first and second and first != second
        client.update_secret_properties("demo", second, enabled=False, tags={"env": "dev"})
        with expect(403):
            client.get_secret("demo")
        assert client.get_secret("DEMO", first).value == "one"
        client.update_secret_properties("demo", second, enabled=True)
        for i in range(25):
            client.set_secret(f"page-{i}", "sample")
        assert {p.name for p in client.list_properties_of_secrets()} == {
            "demo", *(f"page-{i}" for i in range(25))}
        client.begin_delete_secret("demo").result()
        with expect(409):
            client.set_secret("demo", "conflict")

    with vault(binary, root, alongside=True) as (client, url, app_url):
        assert [s.name for s in client.list_deleted_secrets()] == ["demo"]
        client.begin_recover_deleted_secret("demo").result()
        latest = client.get_secret("demo")
        assert latest.value == "two" and latest.properties.tags == {"env": "dev"}
        assert latest.properties.content_type == "text/plain"
        assert {p.version for p in client.list_properties_of_secret_versions("demo")} == {first, second}
        print("Python: auth, versions, paging, restart and recovery passed", flush=True)
        port = url.rsplit(":", 1)[1]
        references(app_url, url, client, latest)
        print("Python: reference rotation, pinned version and disabled secret passed", flush=True)
        app_port = app_url.rsplit(":", 1)[1]
        subprocess.run(["node", "vault.cjs", port, app_port], check=True,
                       env={**os.environ, "NODE_EXTRA_CA_CERTS": ca}, timeout=60)
        subprocess.run(["dotnet", "run", "--file", "vault.cs", "--", port, ca, app_port],
                       check=True, timeout=180)
