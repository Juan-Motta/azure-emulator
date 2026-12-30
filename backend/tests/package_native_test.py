"""Exercise the native packaging command with a locally built release."""
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

from compatibility import ROOT, TESTS, binary_path
from package_native import inspect_binary


class NativePackage(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.out = self.root / "output with spaces"

    def package(self, binary):
        return subprocess.run(
            [sys.executable, "-B", TESTS / "package_native.py", "--output-dir", self.out],
            env=dict(os.environ, AZEMU_BIN=str(binary)), cwd=self.root, capture_output=True,
            text=True, timeout=90,
        )

    def test_portable_archive(self):
        binary = binary_path("release")
        result = self.package(binary)
        self.assertEqual(result.returncode, 0, result.stderr)
        report = json.loads(result.stdout)
        archive, = self.out.iterdir()
        system = {"darwin": "macos", "win32": "windows", "linux": "linux"}[sys.platform]
        arch = {"amd64": "x64", "x86_64": "x64", "arm64": "arm64", "aarch64": "arm64"}
        version = subprocess.check_output([binary, "--version"], text=True).split()[1]
        stem = f"azemu-{version}-{system}-{arch[platform.machine().lower()]}"
        self.assertEqual(archive.name, stem + (".zip" if os.name == "nt" else ".tar.gz"))
        self.assertEqual(report["archive_bytes"], archive.stat().st_size)
        self.assertEqual(report["binary_bytes"], binary.stat().st_size)
        self.assertTrue(report["dependencies"])
        if os.name != "nt":
            with tarfile.open(archive) as package:
                for entry in package:
                    self.assertEqual((entry.uid, entry.gid, entry.uname, entry.gname), (0, 0, "", ""))
        shutil.unpack_archive(archive, self.root)
        folder = self.root / stem
        self.assertEqual({p.name for p in folder.iterdir()}, {binary.name, "LICENSE"})
        self.assertEqual((folder / "LICENSE").read_bytes(), (ROOT.parent / "LICENSE").read_bytes())
        self.assertTrue(os.access(folder / binary.name, os.X_OK))

    def test_wrong_binary_is_not_packaged(self):
        result = self.package(sys.executable)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("expected azemu", result.stderr)
        self.assertFalse(list(self.out.glob("*")))

    def test_windows_rejects_visual_cpp_runtime(self):
        info = "Machine: IMAGE_FILE_MACHINE_AMD64\n  Name: KERNEL32.dll\n  Name: VCRUNTIME140.dll\n"
        with (patch.object(sys, "platform", "win32"), patch.object(shutil, "which", return_value="llvm-readobj"),
              patch("package_native.output", return_value=info)):
            with self.assertRaisesRegex(SystemExit, "VCRUNTIME140.dll"):
                inspect_binary("azemu.exe")


if __name__ == "__main__":
    unittest.main()
