"""Run the three official clients against one isolated azemu database."""
from contextlib import contextmanager
import http.client
import ssl
from pathlib import Path
import os
import subprocess
import sys
import tempfile

from azure.appconfiguration import AzureAppConfigurationClient, ConfigurationSetting
from azure.core import MatchConditions
from azure.core.exceptions import HttpResponseError

from probe import certificate


@contextmanager
def server(binary, root):
    args = [binary, "start", "--port", "0", "--app-config-port", "0",
            "--tls-cert", root / "server.pem", "--tls-key", root / "server.key",
            "--data-dir", root / "state"]
    with subprocess.Popen(args, stdout=subprocess.PIPE, text=True) as process:
        try:
            assert process.stdout.readline().startswith("http://127.0.0.1:")
            url = process.stdout.readline().strip()
            assert url.startswith("https://127.0.0.1:"), url
            yield url
        finally:
            process.terminate()


def client(url, secret="bG9jYWw="):
    connection = f"Endpoint={url};Id=local;Secret={secret}"
    return AzureAppConfigurationClient.from_connection_string(connection, retry_total=0)


@contextmanager
def expect(status):
    try:
        yield
    except HttpResponseError as error:
        assert error.status_code == status, error
    else:
        raise AssertionError(f"Expected HTTP {status}")


def write(url):
    key = "Demo:Python/Color"
    with client(url, "d3Jvbmc=") as wrong, expect(401):
        wrong.get_configuration_setting(key=key)
    with client(url) as app:
        for i in range(101):
            app.set_configuration_setting(ConfigurationSetting(key=f"Page:{i:03}", value=str(i)))
        setting = ConfigurationSetting(key=key, value="blue", content_type="text/plain", tags={"env": "dev"})
        first = app.add_configuration_setting(setting)
        with expect(412):
            app.add_configuration_setting(setting)
        setting.value = "green"
        app.set_configuration_setting(setting, match_condition=MatchConditions.IfNotModified, etag=first.etag)
        with expect(412):
            app.delete_configuration_setting(key=key, match_condition=MatchConditions.IfNotModified, etag=first.etag)
        app.set_configuration_setting(ConfigurationSetting(key=key, label="prod", value="red"))
        items = list(app.list_configuration_settings(key_filter="Demo:Python*", label_filter="prod"))
        assert [(item.key, item.value) for item in items] == [(key, "red")]


def restart(url):
    key = "Demo:Python/Color"
    with client(url) as app:
        page = app.list_configuration_settings(key_filter="Page:*")
        assert [item.value for item in page] == [str(i) for i in range(101)]
        item = app.get_configuration_setting(key=key)
        assert (item.value, item.content_type, item.tags) == ("green", "text/plain", {"env": "dev"})
        app.delete_configuration_setting(key=key)
        with expect(404):
            app.get_configuration_setting(key=key)
        assert app.get_configuration_setting(key=key, label="prod").value == "red"
        app.delete_configuration_setting(key=key, label="prod")


binary = Path(sys.argv[1]).resolve()
work = Path.cwd()
with tempfile.TemporaryDirectory() as directory:
    root = Path(directory)
    os.chdir(root)
    certificate()
    os.chdir(work)
    ca = str(root / "ca.pem")
    os.environ["REQUESTS_CA_BUNDLE"] = ca
    for flags in [["--app-config-port", "0"], ["--tls-cert", "server.pem"],
                  ["--app-config-port", "0", "--tls-cert", root / "server.pem",
                   "--tls-key", root / "ca.key"]]:
        failed = subprocess.run([binary, "start", "--port", "0", "--data-dir", root / "state", *flags],
                                capture_output=True, timeout=5)
        assert failed.returncode != 0 and failed.stderr and not failed.stdout
        assert not (root / "state").exists()
    with server(binary, root) as url:
        tls = ssl.create_default_context(cafile=ca)
        connection = http.client.HTTPSConnection("127.0.0.1", int(url.rsplit(":", 1)[1]),
                                                 context=tls, timeout=5)
        try:
            connection.request("PUT", "/kv/unsigned", b'{"value":"forbidden"}')
            assert connection.getresponse().status == 401
        finally:
            connection.close()
        with client(url) as app, expect(404):
            app.get_configuration_setting(key="unsigned")
        write(url)
    with server(binary, root) as url:
        restart(url)
        print("Python CRUD, labels, filters, ETags, auth and restart passed", flush=True)
        port = url.rsplit(":", 1)[1]
        subprocess.run(["node", "app_config.cjs", port], check=True,
                       env={**os.environ, "NODE_EXTRA_CA_CERTS": ca}, timeout=45)
        subprocess.run(["dotnet", "run", "--file", "app_config.cs", "--", port, ca],
                       check=True, timeout=90)
