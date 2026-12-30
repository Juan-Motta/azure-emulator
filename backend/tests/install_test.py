"""Exercise the standalone installer without contacting GitHub or modifying PATH."""
import hashlib
import io
from pathlib import Path
import platform
import shlex
import shutil
import subprocess
import tomllib
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
import install


class Installer(unittest.TestCase):
    def test_start_command(self):
        self.assertEqual(install.start_command(r"C:\Jane's files\azemu.exe", True),
                         r"& 'C:\Jane''s files\azemu.exe' start --portal --ephemeral")
        path = "/my bin/Jo's $test/azemu"
        self.assertEqual(shlex.split(install.start_command(path, False)),
                         [path, "start", "--portal", "--ephemeral"])

    def test_matrix(self):
        for system, cpu, expected in (
            ("Darwin", "arm64", "macos-arm64.tar.gz"),
            ("Darwin", "x86_64", "macos-x64.tar.gz"),
            ("Linux", "aarch64", "linux-arm64.tar.gz"),
            ("Linux", "x86_64", "linux-x64.tar.gz"),
            ("Windows", "AMD64", "windows-x64.zip"),
        ):
            self.assertEqual(install.target(system, cpu), expected)
        with self.assertRaises(ValueError):
            install.target("Windows", "ARM64")

    def test_unusable_update_preserves_previous_installation(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            binary = folder / install.EXE
            binary.write_bytes(b"previous")
            suffix = install.target(platform.system(), platform.machine())
            stem = "azemu-1.0.0-" + suffix.split(".")[0]
            (folder / stem).mkdir()
            (folder / stem / install.EXE).write_bytes(b"invalid")
            fmt = "zip" if suffix.endswith(".zip") else "gztar"
            archive = Path(shutil.make_archive(str(folder / stem), fmt, folder, stem))
            digest = hashlib.sha256(archive.read_bytes()).hexdigest()
            (folder / "SHA256SUMS").write_text(f"{digest}  {archive.name}\n", encoding="ascii")
            result = subprocess.run(
                [sys.executable, "-B", ROOT / "install.py", "--from-dir", folder,
                 "--bin-dir", folder, "--force"], capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 2, result)
            self.assertIn("--version", result.stderr)
            self.assertEqual(result.stdout, "")
            self.assertEqual(binary.read_bytes(), b"previous")

    def test_native_install_and_update(self):
        version = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["package"]["version"]
        suffix = install.target(platform.system(), platform.machine())
        archive = ROOT / "target/dist" / f"azemu-{version}-{suffix}"
        data = archive.read_bytes()
        checksum = f"{hashlib.sha256(data).hexdigest()}  {archive.name}\n"
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            dest = folder / "my bin"
            binary = dest / install.EXE
            manifest = folder / "SHA256SUMS"
            manifest.write_text(checksum, encoding="ascii")
            local = folder / archive.name
            local.write_bytes(data)

            def run(*args):
                return subprocess.run(
                    [sys.executable, "-B", ROOT / "install.py", "--from-dir", folder,
                     "--bin-dir", dest, *args], cwd=folder, capture_output=True, text=True, timeout=30)

            missing = run("--from-dir", dest)
            self.assertEqual(missing.returncode, 2)
            self.assertIn("release-bundle", missing.stderr)
            self.assertFalse(dest.exists())

            result = run()
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout, f"Installed azemu {version} at {binary}\n")
            self.assertIn(install.start_command(str(binary), sys.platform == "win32"), result.stderr)
            self.assertIn("fourth URL", result.stderr)
            self.assertFalse((folder / ".azemu").exists())
            self.assertEqual(subprocess.check_output([binary, "--version"], cwd=folder, text=True,
                                                     timeout=10).strip(), f"azemu {version}")
            binary.write_bytes(b"old")
            self.assertNotEqual(run().returncode, 0)
            self.assertEqual(binary.read_bytes(), b"old")
            local.write_bytes(b"corrupt")
            result = run("--force")
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("SHA-256", result.stderr)
            self.assertEqual(binary.read_bytes(), b"old")
            self.assertEqual(list(dest.iterdir()), [binary])

            local.write_bytes(data)
            with patch("install.subprocess.check_output", return_value=b"azemu 0.0.1\n"):
                with self.assertRaisesRegex(ValueError, "Expected azemu"):
                    install.install(dest, folder, None, True)
            self.assertEqual(binary.read_bytes(), b"old")

            with patch("install.urlopen", side_effect=[io.BytesIO(checksum.encode()), io.BytesIO(data)]) as get:
                install.install(dest, None, None, True)
                self.assertEqual([call.args[0] for call in get.call_args_list], [
                    install.RELEASES + "/latest/download/SHA256SUMS",
                    install.RELEASES + f"/download/v{version}/{archive.name}"])
            self.assertGreater(binary.stat().st_size, 3)


if __name__ == "__main__":
    unittest.main()
