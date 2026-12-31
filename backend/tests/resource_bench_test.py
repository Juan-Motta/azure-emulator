"""Public CLI checks for the resource probe, without Azure SDKs."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

import resource_bench as bench
from ephemeral import alive


class ResourceBench(unittest.TestCase):
    def test_windows_pipe_and_counters(self):
        read, write = os.pipe()
        with os.fdopen(read, "rb") as stream, os.fdopen(write, "wb") as writer, patch.object(sys, "platform", "win32"):
            writer.write(b'{"port": 1}\r\n')
            writer.flush()
            self.assertEqual(bench.endpoints(stream, time.perf_counter() + 2), {"port": 1})
            with patch.object(subprocess, "check_output", return_value=b"2097152\r\n125000\r\n"):
                self.assertEqual(bench.windows_usage(123), (2, 12.5))

    def probe(self, *args, service="blob", **env):
        return subprocess.run(
            [sys.executable, "-B", Path(__file__).with_name("resource_bench.py"),
             "--service", service, "--output", "json", *args],
            env={**os.environ, **env}, capture_output=True, text=True, timeout=30,
        )

    def test_event_grid(self):
        result = self.probe("--iterations", "3", service="event-grid")
        self.assertEqual(result.returncode, 0, result.stderr)
        row, = json.loads(result.stdout)["results"]
        self.assertEqual(row["service"], "event-grid")
        self.assertGreater(row["ops_s"], 0)

    def test_single_operation(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = self.probe("--iterations", "1", TMPDIR=tmp, TMP=tmp, TEMP=tmp)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(list(Path(tmp).iterdir()), [])
        report = json.loads(result.stdout)
        binary = bench.binary_path("release")
        self.assertEqual(report["emulator"], subprocess.check_output([binary, "--version"], text=True).strip())
        self.assertEqual(report["iterations"], 1)
        row, = report["results"]
        self.assertEqual(row["service"], "blob")
        # Windows CPU accounting may not advance a full tick in one operation.
        if os.name == "nt":
            self.assertGreaterEqual(row["cpu_ms"], 0)
        else:
            self.assertGreater(row["cpu_ms"], 0)
        for metric in ("startup_ms", "peak_rss_mib", "ops_s", "p50_ms"):
            self.assertGreater(row[metric], 0)
        self.assertEqual(row["p50_ms"], row["p95_ms"])

    def test_invalid_count(self):
        result = self.probe("--iterations", "0")
        self.assertEqual(result.returncode, 2)
        self.assertIn("--iterations", result.stderr)
        self.assertEqual(result.stdout, "")

    def test_failed_version_check_is_not_a_measurement(self):
        result = self.probe(AZEMU_BIN="missing-azemu")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("AZEMU_BIN", result.stderr)
        self.assertEqual(result.stdout, "")

    def test_failed_start_is_not_a_measurement(self):
        result = self.probe(AZEMU_BIN=sys.executable)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("blob", result.stderr)
        self.assertEqual(result.stdout, "")

    def stalled(self, mode):
        if os.name != "posix":
            self.skipTest("Unix executable fixture and process groups")
        root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        tmp = root / "tmp"
        tmp.mkdir()
        binary = root / "azemu"
        binary.write_text(f"""#!{sys.executable}
import os, signal, sys, time
from pathlib import Path
if sys.argv[1] == "--version":
    print("azemu test")
    sys.exit()
if sys.argv[1] == "start":
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    print("{{", end="", flush=True)
Path(__file__).with_name("pid").write_text(str(os.getpid()))
time.sleep(15)
""")
        binary.chmod(0o700)
        service = "identity" if mode == "identity" else "blob"
        command = "import resource_bench as b; b.START_TIMEOUT = 1; b.main()"
        with subprocess.Popen(
            [sys.executable, "-B", "-c", command, "--service", service], cwd=Path(__file__).parent,
            env=dict(os.environ, TMPDIR=str(tmp), AZEMU_BIN=str(binary)), start_new_session=True,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        ) as proc:
            try:
                if mode == "cancel":
                    deadline = time.monotonic() + 4
                    while not (root / "pid").exists() and time.monotonic() < deadline:
                        time.sleep(.01)
                    proc.terminate()
                out, err = proc.communicate(timeout=6)
                self.assertEqual(out, "")
                if mode == "cancel":
                    self.assertEqual(proc.returncode, 128 + signal.SIGTERM, err)
                else:
                    self.assertNotEqual(proc.returncode, 0)
                    self.assertIn("timed out", err)
                self.assertFalse(alive(int((root / "pid").read_text())))
                self.assertEqual(list(tmp.iterdir()), [])
            finally:
                try:
                    os.killpg(proc.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass

    def test_cancel_reaps_unresponsive_server(self):
        self.stalled("cancel")

    def test_partial_json_times_out(self):
        self.stalled("partial")

    def test_create_app_times_out(self):
        self.stalled("identity")


if __name__ == "__main__":
    unittest.main()
