"""Local release gates. No repository credentials or network required."""
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import release


class Release(unittest.TestCase):
    def test_versions(self):
        for version in ("0.9.0", "1.0.0", "1.0.0-rc.1", "2.1.0-alpha-1"):
            release.validate(version, "v" + version)
        for version in ("1.0", "01.0.0", "1.0.0-01", "1.0.0-rc..1", "1.0.0+local"):
            with self.subTest(version=version), self.assertRaises(ValueError):
                release.validate(version, "v" + version)

    def test_tag_must_match_manifest(self):
        for tag in ("0.9.0", "v0.9.1", "v0.9.0-rc.1"):
            with self.assertRaises(ValueError):
                release.validate("0.9.0", tag)

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.inputs = self.root / "artifacts"
        self.dest = self.root / "release"
        self.files = []
        for i, suffix in enumerate(("linux-x64.tar.gz", "linux-arm64.tar.gz", "macos-x64.tar.gz",
                                    "macos-arm64.tar.gz", "windows-x64.zip")):
            path = self.inputs / str(i) / f"azemu-{release.VERSION}-{suffix}"
            path.parent.mkdir(parents=True)
            path.write_bytes(f"package {i}".encode())
            self.files.append(path)

    def prepare(self):
        return subprocess.run(
            [sys.executable, "-B", release.__file__, "--tag", "v" + release.VERSION,
             "--artifacts", self.inputs, "--output-dir", self.dest],
            cwd=self.root, capture_output=True, text=True, timeout=10)

    def test_exact_archives_and_checksums(self):
        result = self.prepare()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual({p.name for p in self.dest.iterdir()}, {"SHA256SUMS", *(p.name for p in self.files)})
        expected = []
        for source in sorted(self.files, key=lambda p: p.name):
            self.assertEqual((self.dest / source.name).read_bytes(), source.read_bytes())
            expected.append(f"{hashlib.sha256(source.read_bytes()).hexdigest()}  {source.name}\n")
        self.assertEqual((self.dest / "SHA256SUMS").read_bytes(), "".join(expected).encode())
        self.assertNotEqual(self.prepare().returncode, 0)  # Never mix with an existing bundle.

    def test_invalid_matrix_produces_no_bundle(self):
        original = self.files[-1]
        wrong = original.with_name("azemu-0.0.0-windows-x64.zip")
        original.rename(wrong)
        for path in (wrong, original.with_name(self.files[0].name), original, None):
            with self.subTest(path=path):
                if path is not None:
                    path.write_bytes(b"" if path == original else b"unexpected")
                result = self.prepare()
                self.assertNotEqual(result.returncode, 0)
                self.assertFalse(self.dest.exists())
                if path is not None:
                    path.unlink()


if __name__ == "__main__":
    unittest.main()
