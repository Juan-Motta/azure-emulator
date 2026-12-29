"""Run one SDK client against an isolated HTTPS or AMQP listener."""
from contextlib import chdir
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
from urllib.parse import urlsplit

from config.probe import certificate


def run(service, command):
    binary = os.environ["AZEMU_BIN"]
    with tempfile.TemporaryDirectory() as tmp:
        if command[0] == "dotnet":
            try:
                build = subprocess.run(["dotnet", "build", command[1], "--no-restore", "-o", tmp])
            except OSError as error:
                print(error, file=sys.stderr)
                return 127
            if build.returncode:
                return build.returncode
            command = ["dotnet", str(Path(tmp) / "client.dll")]
        start = [binary, "start", "--port", "0", "--output", "json"]
        env = os.environ.copy()
        bypass = [env.get("NO_PROXY"), env.get("no_proxy"), "127.0.0.1", "localhost"]
        env["NO_PROXY"] = env["no_proxy"] = ",".join(filter(None, bypass))
        if service == "service-bus":
            args = ["--matrix"]
        else:
            with chdir(tmp):
                certificate()
            start.extend(["--tls-cert", "server.pem", "--tls-key", "server.key"])
            ca = str(Path(tmp) / "ca.pem")
            env.update(REQUESTS_CA_BUNDLE=ca, NODE_EXTRA_CA_CERTS=ca)
            args = [ca, service]
        if service in ("cosmos", "service-bus"):
            endpoint = "cosmos" if service == "cosmos" else "serviceBus"
            fixture = Path(__file__).resolve().parent / service.replace("-", "_") / "fixtures.json"
            start.extend(["--ephemeral", f"--{service}-port", "0", "--fixtures", fixture])
        else:
            endpoint = "identity"
            app = json.loads(subprocess.check_output([binary, "identity", "create-app", "--data-dir", tmp]))
            env.update(AZEMU_CLIENT_ID=app["client_id"], AZEMU_CLIENT_SECRET=app["client_secret"])
            start.extend(["--data-dir", tmp, "--identity-port", "0", "--app-config-port", "0", "--vault-port", "0"])
        with subprocess.Popen(start, cwd=tmp, stdout=subprocess.PIPE) as server:
            try:
                urls = json.loads(server.stdout.readline())
                if endpoint == "identity":
                    env.update(AZEMU_CONFIG=urls["appConfig"], AZEMU_VAULT=urls["vault"])
                port = str(urlsplit(urls[endpoint]).port)
                return subprocess.call([*command, port, *args], env=env)
            finally:
                server.terminate()


if __name__ == "__main__":
    sys.exit(run(sys.argv[1], sys.argv[2:]))
