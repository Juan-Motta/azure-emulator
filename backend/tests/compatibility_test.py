"""Exercise the public compatibility CLI without installing Azure SDKs."""
import json
import os
from pathlib import Path
import signal
import socket
from shutil import which
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, patch

import compatibility
from ephemeral import BINARY, alive

RUNNER = Path(__file__).with_name("compatibility.py").resolve()


class Compatibility(unittest.TestCase):
    def test_binary_paths(self):
        with patch.dict(os.environ):
            os.environ.pop("AZEMU_BIN", None)
            for system, name in [("win32", "azemu.exe"), ("linux", "azemu"), ("darwin", "azemu")]:
                with patch.object(sys, "platform", system):
                    self.assertEqual(compatibility.binary_path(), compatibility.ROOT / "target/debug" / name)
            os.environ["AZEMU_BIN"] = "custom path/server"
            self.assertEqual(compatibility.binary_path("release"), Path("custom path/server").resolve())

    def invoke(self, *args, binary=BINARY, **env):
        with tempfile.TemporaryDirectory() as cwd:
            return subprocess.run(
                [sys.executable, "-B", RUNNER, *args], cwd=cwd, capture_output=True,
                env=dict(os.environ, AZEMU_BIN=str(binary), **env), text=True, timeout=45,
            )

    def test_quick_json(self):
        result = self.invoke("--quick", "--output", "json")
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads(result.stdout)
        self.assertEqual(report["emulator"], subprocess.check_output([BINARY, "--version"], text=True).strip())
        self.assertEqual([r["service"] for r in report["results"]], ["blob", "queue", "table"])
        for row in report["results"]:
            self.assertEqual((row["scenario"], row["status"]), ("rest", "passed"))
            self.assertGreater(row["duration_ms"], 0)

    def test_filtered_text(self):
        result = self.invoke("--quick", "--service", "queue")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("queue", result.stdout)
        self.assertNotIn("blob", result.stdout)
        self.assertIn("passed", result.stdout)

    def test_missing_runtime_is_not_a_pass(self):
        result = self.invoke("--language", "dotnet", "--service", "blob", "--output", "json", PATH="")
        self.assertEqual(result.returncode, 1, result.stderr)
        row, = json.loads(result.stdout)["results"]
        self.assertEqual((row["service"], row["language"], row["status"]), ("blob", "dotnet", "unavailable"))

    @unittest.skipUnless(os.name == "posix", "Unix executable with a missing interpreter")
    def test_launch_error_preserves_json(self):
        with tempfile.TemporaryDirectory() as root:
            runtime = Path(root) / "dotnet"
            runtime.write_text("#!/missing-azemu-interpreter\n")
            runtime.chmod(0o700)
            result = self.invoke("--language", "dotnet", "--output", "json", PATH=root)
        self.assertEqual(result.returncode, 1)
        rows = json.loads(result.stdout)["results"]
        self.assertEqual([r["service"] for r in rows],
                         ["blob", "queue", "table", "app-config", "vault", "identity", "cosmos", "service-bus"])
        self.assertTrue(all(r["status"] == "unavailable" and r["reason"] for r in rows))

    def test_sdk_selection(self):
        for service, package in [("app-config", "Azure.Data.AppConfiguration"),
                                 ("vault", "Azure.Security.KeyVault.Secrets"),
                                 ("identity", "Azure.Identity"),
                                 ("cosmos", "Microsoft.Azure.Cosmos"),
                                 ("service-bus", "Azure.Messaging.ServiceBus")]:
            with self.subTest(service=service):
                result = self.invoke("--service", service, "--language", "dotnet", "--output", "json", PATH="")
                self.assertEqual(result.returncode, 1, result.stderr)
                row, = json.loads(result.stdout)["results"]
                self.assertEqual((row["service"], row["package"], row["status"]), (service, package, "unavailable"))
                self.assertEqual(self.invoke("--service", service, "--quick").returncode, 2)

    def test_service_bus_uses_an_isolated_amqp_listener_without_openssl(self):
        client = """import socket, sys
port, mode = sys.argv[1:]
assert mode == "--matrix"
with socket.create_connection(("127.0.0.1", int(port)), timeout=3) as sock:
    sock.sendall(b"AMQP\\x03\\x01\\x00\\x00")
    assert sock.makefile("rb").read(8) == b"AMQP\\x03\\x01\\x00\\x00"
"""
        with patch.dict(os.environ, PATH=""):
            code, output = compatibility.run_probe(
                [sys.executable, "-B", "sdk_server.py", "service-bus", sys.executable, "-c", client], BINARY)
        self.assertEqual(code, 0, output)

    def test_cosmos_does_not_require_identity_packages(self):
        def version(package):
            self.assertEqual(package, "azure-cosmos")
            return "4.17.2"

        with patch.object(compatibility.metadata, "version", version):
            command, package, sdk = compatibility.prepare("cosmos", "python", False)
        self.assertEqual((command[-1], package, sdk), ("cosmos/client.py", "azure-cosmos", "4.17.2"))

    @unittest.skipUnless(which("openssl"), "requires OpenSSL")
    def test_https_proxy_exclusions_are_local_to_the_client(self):
        client = """import os
for name in ("NO_PROXY", "no_proxy"):
    hosts = os.environ[name].split(",")
    assert {"127.0.0.1", "localhost", "internal.test"} <= set(hosts)
"""
        with patch.dict(os.environ, NO_PROXY="internal.test", no_proxy="internal.test"):
            code, output = compatibility.run_probe(
                [sys.executable, "-B", "sdk_server.py", "identity", sys.executable, "-c", client], BINARY)
            self.assertEqual(code, 0, output)
            self.assertEqual(os.environ["NO_PROXY"], "internal.test")
            self.assertEqual(os.environ["no_proxy"], "internal.test")

    def test_missing_secondary_python_sdk(self):
        def version(package):
            if package == "azure-keyvault-secrets":
                raise compatibility.metadata.PackageNotFoundError(package)
            return "1.0"

        with (patch.object(compatibility.metadata, "version", version),
              patch.object(compatibility, "run_probe", return_value=(0, b"")) as run):
            row = compatibility.check("app-config", "python", False, BINARY)
            run.assert_not_called()
            self.assertEqual(row["status"], "unavailable")
            self.assertIn("azure-keyvault-secrets", row["reason"])

    @unittest.skipUnless(which("node"), "requires Node.js")
    def test_missing_secondary_javascript_sdk(self):
        with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, NODE_PATH=""):
            root = Path(tmp)
            (root / "identity").mkdir()
            package = root / "node_modules/@azure/app-configuration"
            package.mkdir(parents=True)
            (package / "package.json").write_text('{"version":"1.0.0"}')
            with (patch.object(compatibility, "TESTS", root),
                  patch.dict(compatibility.CASES, vault=("unused", "@azure/missing-test-package", "unused")),
                  patch.object(compatibility, "run_probe") as run):
                row = compatibility.check("app-config", "javascript", False, BINARY)
                run.assert_not_called()
            self.assertEqual(row["status"], "unavailable", row)
            self.assertIn("@azure/missing-test-package", row["reason"])

    @unittest.skipUnless(os.name == "posix", "executable shell fixture")
    def test_dotnet_missing_restore_is_not_a_contract_failure(self):
        with tempfile.TemporaryDirectory() as tmp:
            runtime = Path(tmp) / "dotnet"
            runtime.write_text("#!/bin/sh\necho 'error NETSDK1004: missing assets'\nexit 1\n")
            runtime.chmod(0o700)
            result = self.invoke("--service", "vault", "--language", "dotnet", "--output", "json",
                                 PATH=tmp + os.pathsep + os.environ["PATH"])
            self.assertEqual(result.returncode, 1, result.stderr)
            row, = json.loads(result.stdout)["results"]
            self.assertEqual(row["status"], "unavailable")
            self.assertIn("NETSDK1004", row["reason"])

    def test_windows_timeout_targets_the_probe_tree(self):
        proc = Mock(pid=123)
        with (patch.object(sys, "platform", "win32"), patch.dict(os.environ, SystemRoot="Windows"),
              patch.object(subprocess, "run") as run):
            compatibility.stop_probe(proc)
        command = run.call_args.args[0]
        self.assertEqual(Path(command[0]).name.lower(), "taskkill.exe")
        self.assertEqual(command[1:], ["/PID", "123", "/T", "/F"])
        self.assertGreater(run.call_args.kwargs["timeout"], 0)

    def test_windows_cleanup_falls_back_if_taskkill_fails(self):
        for env in ({}, {"SystemRoot": "Windows"}):
            proc = Mock(pid=123)
            with (self.subTest(env=env), patch.object(sys, "platform", "win32"),
                  patch.dict(os.environ, env, clear=True),
                  patch.object(subprocess, "run", side_effect=subprocess.TimeoutExpired("taskkill", 5)),
                  patch("sys.stderr") as stderr):
                compatibility.stop_probe(proc)
                proc.kill.assert_called_once_with()
                self.assertIn("cleanup", str(stderr.write.call_args_list))

    def test_timeout_removes_temporary_data_and_stops_descendants(self):
        with tempfile.TemporaryDirectory() as root:
            marker = Path(root) / "started"
            script = """
import pathlib, subprocess, sys, tempfile
pathlib.Path(tempfile.gettempdir(), "leftover.sqlite").touch()
child = '''
import pathlib, socket, sys, time
with socket.socket() as listener:
    listener.bind(("127.0.0.1", 0))
    listener.listen()
    pathlib.Path(sys.argv[1]).write_text(str(listener.getsockname()[1]))
    time.sleep(12)
'''
subprocess.run([sys.executable, "-c", child, sys.argv[1]])
"""
            command = [sys.executable, "-c", script, str(marker)]
            with (
                patch.object(tempfile, "tempdir", root),
                patch.dict(os.environ, TMPDIR=root, TEMP=root, TMP=root),
                patch.object(compatibility, "prepare", return_value=(command, None, None)),
                patch.object(compatibility, "TIMEOUT", 2),
            ):
                start = time.monotonic()
                row = compatibility.check("queue", "python", True, BINARY)
                self.assertLess(time.monotonic() - start, 10)
            self.assertEqual(row["status"], "failed")
            self.assertIn("timeout", row["reason"])
            self.assertEqual(list(Path(root).iterdir()), [marker])
            with socket.socket() as client:
                client.settimeout(1)
                self.assertNotEqual(client.connect_ex(("127.0.0.1", int(marker.read_text()))), 0)

    @unittest.skipUnless(os.name == "posix", "Unix process groups")
    def test_interrupt_stops_active_probe(self):
        for sig in (signal.SIGINT, signal.SIGTERM):
            with self.subTest(sig=sig), tempfile.TemporaryDirectory() as root:
                binary = Path(root) / "azemu"
                binary.write_text('#!/bin/sh\nif [ "$1" = --version ]; then echo "azemu test"; exit 0; fi\n'
                                  'echo "$PPID $$" > "$READY"\nexec /bin/sleep 8\n')
                binary.chmod(0o700)
                ready = Path(root) / "ready"
                env = dict(os.environ, AZEMU_BIN=str(binary), READY=str(ready), TMPDIR=root)
                with subprocess.Popen([sys.executable, "-B", RUNNER, "--quick", "--service", "blob"],
                                      env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
                    try:
                        deadline = time.monotonic() + 5
                        while not (ready.exists() and ready.stat().st_size):
                            self.assertLess(time.monotonic(), deadline)
                            time.sleep(0.01)
                        probe, server = map(int, ready.read_text().split())
                        proc.send_signal(sig)
                        _, error = proc.communicate(timeout=3)
                        self.assertEqual(proc.returncode, 128 + sig)
                        self.assertNotIn(b"Traceback", error)
                        deadline = time.monotonic() + 2
                        while alive(probe) or alive(server):
                            self.assertLess(time.monotonic(), deadline)
                            time.sleep(0.01)
                        self.assertEqual(set(Path(root).iterdir()), {ready, binary})
                    finally:
                        if proc.poll() is None:
                            proc.kill()

    @unittest.skipUnless(os.name == "posix", "executable shell fixture")
    def test_failed_probe_does_not_stop_the_report(self):
        with tempfile.TemporaryDirectory() as root:
            binary = Path(root) / "broken azemu"
            binary.write_text('#!/bin/sh\n[ "$1" = --version ] || exit 1\necho "azemu test"\n')
            binary.chmod(0o700)
            result = self.invoke("--quick", "--output", "json", binary=binary)
        self.assertEqual(result.returncode, 1)
        self.assertTrue(result.stderr)
        self.assertEqual([r["status"] for r in json.loads(result.stdout)["results"]], ["failed"] * 3)

    def test_missing_binary_and_invalid_selection(self):
        result = self.invoke("--quick", binary="missing-azemu")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("AZEMU_BIN", result.stderr)
        self.assertEqual(self.invoke("--quick", "--language", "javascript").returncode, 2)


if __name__ == "__main__":
    unittest.main()
