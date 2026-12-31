"""Measure one local azemu process per service on macOS, Linux or Windows."""
import argparse
from contextlib import ExitStack, chdir, closing, suppress
from http.client import HTTPConnection, HTTPSConnection
import json
from math import ceil
import os
from pathlib import Path
import platform
import select
import signal
import sqlite3
import ssl
from statistics import median
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import perf_counter, sleep
from unittest.mock import patch
from urllib.parse import urlsplit

from compatibility import CASES, TESTS, binary_path, cancel
from config.probe import certificate
from identity.validation import issue
from integrated import call
from rest import request
from table_rest import ENTITY, ITEM, send

SERVICES = (*CASES, "event-grid")
TLS = {"app-config", "vault", "identity", "cosmos", "event-grid"}
START_TIMEOUT = 30


def endpoints(stream, deadline):
    if sys.platform == "win32":
        # Windows select() only accepts sockets, not subprocess pipes.
        from queue import Empty, Queue
        from threading import Thread

        lines = Queue()
        Thread(target=lambda: lines.put(stream.readline(65537)), daemon=True).start()
        try:
            line = lines.get(timeout=max(0, deadline - perf_counter()))
        except Empty:
            raise TimeoutError("startup timed out") from None
        if not line.endswith(b"\n") or len(line) > 65536:
            raise ValueError("missing or invalid endpoint JSON")
        return json.loads(line)
    line = bytearray()
    while b"\n" not in line:
        remaining = deadline - perf_counter()
        if remaining <= 0 or not select.select([stream], [], [], remaining)[0]:
            raise TimeoutError("startup timed out")
        chunk = os.read(stream.fileno(), 4096)
        if not chunk or len(line) + len(chunk) > 65536:
            raise ValueError("missing or invalid endpoint JSON")
        line.extend(chunk)
    return json.loads(line.partition(b"\n")[0])


def windows_usage(pid):
    # Integer counters avoid locale-dependent decimal separators.
    command = f"$p = Get-Process -Id {pid} -ErrorAction Stop; $p.PeakWorkingSet64; $p.TotalProcessorTime.Ticks"
    output = subprocess.check_output(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command],
                                     timeout=10)
    peak, ticks = map(int, output.split())
    return peak / 1048576, ticks / 10000


def stop(proc):
    # Popen.wait/poll would discard the per-PID usage collected by wait4.
    try:
        with suppress(ProcessLookupError):
            os.kill(proc.pid, signal.SIGTERM)
        deadline = perf_counter() + 2
        while perf_counter() < deadline:
            pid, status, usage = os.wait4(proc.pid, os.WNOHANG)
            if pid:
                proc.returncode = os.waitstatus_to_exitcode(status)
                return (usage.ru_maxrss / (1048576 if sys.platform == "darwin" else 1024),
                        (usage.ru_utime + usage.ru_stime) * 1000)
            sleep(.01)
    finally:
        if proc.returncode is None:
            proc.kill()
            proc.wait(timeout=2)
    return None


def workload(stack, service, urls, app):
    if service == "service-bus":
        from azure.servicebus import ServiceBusClient, ServiceBusMessage

        client = stack.enter_context(ServiceBusClient.from_connection_string(
            f"Endpoint={urls['serviceBus'].rstrip('/')};SharedAccessKeyName=RootManageSharedAccessKey;"
            "SharedAccessKey=SAS_KEY_VALUE;UseDevelopmentEmulator=true;", retry_total=0))
        sender = stack.enter_context(client.get_queue_sender("orders"))

        def publish():
            sender.send_messages(ServiceBusMessage("sample"), timeout=10)
            return True  # A rejected transfer raises instead.

        return publish

    if service == "cosmos":
        from cosmos.client import connect

        stack.enter_context(patch.dict(os.environ, REQUESTS_CA_BUNDLE=str(Path("ca.pem").resolve()),
                                      NO_PROXY="127.0.0.1", no_proxy="127.0.0.1"))
        client = stack.enter_context(connect(urls["cosmos"]))
        orders = client.get_database_client("Store").get_container_client("Orders")
        return lambda: orders.read_item("same", partition_key="a")["value"] == 1

    key = {"app-config": "appConfig", "event-grid": "eventGrid"}.get(service, service)
    endpoint = urlsplit(urls[key])
    if service in TLS:
        tls = ssl.create_default_context(cafile="ca.pem")
        conn = HTTPSConnection(endpoint.netloc, context=tls, timeout=10)
    else:
        conn = HTTPConnection(endpoint.netloc, timeout=10)
    stack.enter_context(closing(conn))
    if service == "event-grid":
        body = json.dumps([dict(id="1", eventType="Created", subject="/orders",
                                eventTime="2026-01-01T00:00:00Z", data="x" * 1024)])
        headers = {"Content-Type": "application/json", "aeg-sas-key": "orders-key"}

        def publish_event():
            conn.request("POST", "/api/events?api-version=2018-01-01", body, headers)
            with conn.getresponse() as response:
                return response.status == 200 and not response.read()

        return publish_event
    if service == "identity":
        return lambda: bool(issue(conn, app, "vault.azure.net"))
    if service in ("app-config", "vault"):
        path = "/kv/k0?api-version=1.0" if service == "app-config" else "/secrets/s0?api-version=7.4"
        call(conn, "PUT", path, {"value": "sample"})
        return lambda: call(conn, "GET", path)["value"] == "sample"
    if service == "blob":
        data = b"x" * 1024
        assert request(conn, "PUT", "?restype=container")[0] == 201
        assert request(conn, "PUT", "/item", data)[0] == 201
        return lambda: request(conn, "GET", "/item")[:2] == (200, data)
    if service == "queue":
        msg = b"<QueueMessage><MessageText>sample</MessageText></QueueMessage>"
        assert request(conn, "PUT", "")[0] == 201
        assert request(conn, "POST", "/messages", msg)[0] == 201

        def peek():
            status, body, _ = request(conn, "GET", "/messages?peekonly=true")
            return status == 200 and b"<MessageText>sample</MessageText>" in body

        return peek
    if service == "table":
        assert send(conn, "POST", "Tables", {"TableName": "Orders"})[0] == 201
        assert send(conn, "POST", "Orders", ENTITY)[0] == 201
        return lambda: send(conn, "GET", ITEM)[1]["RowKey"] == ENTITY["RowKey"]
    raise ValueError(service)


def measure(binary, service, iterations):
    args = [binary, "start", "--port", "0", "--output", "json"]
    if service != "blob":
        args.extend([f"--{service}-port", "0"])
    if service in TLS:
        certificate()
        args.extend(["--tls-cert", "server.pem", "--tls-key", "server.key"])
    if service == "event-grid":
        Path("topics.json").write_text(json.dumps([dict(name="orders", schema="EventGrid", key="orders-key")]))
        args.extend(["--event-grid-topics", "topics.json"])
    app = None
    if service == "cosmos":
        args.extend(["--ephemeral", "--fixtures", TESTS / "cosmos/fixtures.json"])
    else:
        args.extend(["--data-dir", "state"])
    if service == "identity":
        app = json.loads(subprocess.check_output(
            [binary, "identity", "create-app", "--data-dir", "state"], timeout=START_TIMEOUT))

    samples = []
    start = perf_counter()
    tmp = os.getcwd()
    proc = subprocess.Popen(args, stdout=subprocess.PIPE, env=dict(os.environ, TMPDIR=tmp, TMP=tmp, TEMP=tmp))
    with proc.stdout:
        try:
            urls = endpoints(proc.stdout, start + START_TIMEOUT)
            startup = perf_counter() - start
            with ExitStack() as stack:
                operation = workload(stack, service, urls, app)
                for i in range(iterations + 1):
                    before = perf_counter()
                    if not operation():
                        raise ValueError("unexpected response")
                    if i:  # Exclude the first request and connection setup.
                        samples.append((perf_counter() - before) * 1000)
            if sys.platform == "win32":
                usage = windows_usage(proc.pid)
                if proc.poll() is not None:
                    raise RuntimeError(f"server exited with status {proc.returncode}")
        finally:
            if sys.platform == "win32":
                proc.terminate()
                proc.wait(timeout=2)
            else:
                usage = stop(proc)
    if usage is None:
        raise TimeoutError("server shutdown timed out")
    if sys.platform != "win32" and proc.returncode not in (0, -signal.SIGTERM):
        raise RuntimeError(f"server exited with status {proc.returncode}")
    if service == "event-grid":
        with closing(sqlite3.connect("state/blob.sqlite")) as db:
            count, = db.execute("SELECT COUNT(*) FROM event_grid_events WHERE topic='orders'").fetchone()
            if count != iterations + 1:
                raise ValueError("published event count mismatch")
    return dict(service=service, startup_ms=round(startup * 1000, 3),
                peak_rss_mib=round(usage[0], 2), cpu_ms=round(usage[1], 3),
                ops_s=round(iterations * 1000 / sum(samples), 1),
                p50_ms=round(median(samples), 4), p95_ms=round(sorted(samples)[ceil(.95 * iterations) - 1], 4))


def main():
    signal.signal(signal.SIGINT, cancel)
    signal.signal(signal.SIGTERM, cancel)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--service", choices=SERVICES, help="default: all services, sequentially")
    parser.add_argument("--iterations", type=int, default=100, help="timed requests per service (default: 100)")
    parser.add_argument("--output", choices=("text", "json"), default="text")
    args = parser.parse_args()
    if args.iterations < 1:
        parser.error("--iterations must be positive")
    if not __debug__ or sys.platform not in ("darwin", "linux", "win32"):
        parser.error("use Python without -O on macOS, Linux or Windows")
    binary = binary_path("release")
    try:
        version = subprocess.check_output([binary, "--version"], text=True, timeout=10).strip()
    except (OSError, subprocess.SubprocessError) as error:
        parser.error(f"check AZEMU_BIN ({binary}): {error}")
    results = []
    for service in [args.service] if args.service else SERVICES:
        try:
            with TemporaryDirectory() as tmp, chdir(tmp):
                results.append(measure(binary, service, args.iterations))
        except Exception as error:
            sys.exit(f"{service}: {type(error).__name__}: {error}")
    if args.output == "json":
        print(json.dumps(dict(emulator=version, platform=platform.platform(), iterations=args.iterations, results=results)))
    else:
        print(f"{version} · {platform.platform()} · {args.iterations} timed requests per service")
        print("".join(f"{key:>14}" for key in results[0]))
        for row in results:
            print("".join(f"{value:>14}" for value in row.values()))


if __name__ == "__main__":
    main()
