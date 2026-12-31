"""Run from an isolated SDK directory with the Rust example path as argument."""
import os
from pathlib import Path
import socket
import ssl
import subprocess
import sys
import tempfile


def certificate():
    Path("ca.cnf").write_text(
        "[req]\ndistinguished_name=dn\nx509_extensions=ca\n[dn]\n[ca]\n"
        "basicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\nsubjectKeyIdentifier=hash\n"
    )
    Path("extensions").write_text(
        "authorityKeyIdentifier=keyid:always\n"
        "basicConstraints=critical,CA:FALSE\nsubjectAltName=IP:127.0.0.1\nextendedKeyUsage=serverAuth\n"
    )
    for command in (
        "req -config ca.cnf -x509 -newkey rsa:2048 -nodes -days 1 -subj /CN=ProbeCA -keyout ca.key -out ca.pem",
        "req -new -newkey rsa:2048 -nodes -subj /CN=127.0.0.1 -keyout server.key -out server.csr",
        "x509 -req -in server.csr -CA ca.pem -CAkey ca.key -set_serial 1 -days 1 -extfile extensions -out server.pem",
    ):
        subprocess.run(["openssl", *command.split()], check=True, stderr=subprocess.PIPE)


def run(port, ca, dotnet=("dotnet", "run", "--file", "client.cs", "--")):
    with socket.create_connection(("127.0.0.1", int(port)), timeout=5) as sock:
        try:
            ssl.create_default_context().wrap_socket(sock, server_hostname="127.0.0.1")
        except ssl.SSLCertVerificationError:
            print("Untrusted certificate rejected")
        else:
            raise AssertionError("Unexpected trust in temporary CA")

    clients = [
        ([sys.executable, "-B", "client.py", port], {"REQUESTS_CA_BUNDLE": ca}),
        (["node", "client.cjs", port], {"NODE_EXTRA_CA_CERTS": ca}),
        ([*dotnet, port, ca], {}),
    ]
    for command, extra in clients:
        subprocess.run(command, env={**os.environ, **extra}, timeout=90, check=True)


def probe(binary, check):
    binary = Path(binary).resolve()
    work = Path.cwd()
    with tempfile.TemporaryDirectory() as directory:
        os.chdir(directory)
        certificate()
        with subprocess.Popen([binary, "server.pem", "server.key"], stdout=subprocess.PIPE, text=True) as server:
            try:
                os.chdir(work)
                check(server.stdout.readline().strip(), str(Path(directory) / "ca.pem"))
            finally:
                server.terminate()
            return server.stdout.read().splitlines()


if __name__ == "__main__":
    probe(sys.argv[1], run)
