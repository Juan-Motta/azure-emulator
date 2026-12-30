"""Validate a release tag and assemble the native archives without rebuilding them."""
import argparse
import hashlib
from pathlib import Path
import re
import shutil
import tomllib

VERSION = tomllib.loads((Path(__file__).resolve().parents[1] / "Cargo.toml").read_text("utf-8"))["package"]["version"]
TARGETS = ("linux-x64.tar.gz", "linux-arm64.tar.gz", "macos-x64.tar.gz",
           "macos-arm64.tar.gz", "windows-x64.zip")


def validate(version, tag):
    number = r"(?:0|[1-9][0-9]*)"
    identifier = rf"(?:{number}|[0-9A-Za-z-]*[A-Za-z-][0-9A-Za-z-]*)"
    if not re.fullmatch(rf"{number}\.{number}\.{number}(?:-{identifier}(?:\.{identifier})*)?", version):
        raise ValueError("Expected a SemVer version without build metadata")
    if tag is not None and tag != f"v{version}":
        raise ValueError(f"Expected tag v{version} to match Cargo.toml")


def bundle(artifacts, destination):
    archives = []
    for folder in artifacts.iterdir():
        files = list(folder.iterdir()) if folder.is_dir() and not folder.is_symlink() else []
        if len(files) != 1 or files[0].is_symlink() or not files[0].is_file() or not files[0].stat().st_size:
            raise ValueError(f"Expected one non-empty archive in {folder}")
        archives.append(files[0])

    expected = sorted(f"azemu-{VERSION}-{target}" for target in TARGETS)
    if sorted(p.name for p in archives) != expected:
        raise ValueError(f"Expected exactly these archives: {', '.join(expected)}")

    destination.mkdir()
    sums = []
    for archive in sorted(archives, key=lambda p: p.name):
        target = shutil.copyfile(archive, destination / archive.name)
        with target.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        sums.append(f"{digest}  {target.name}\n")
    (destination / "SHA256SUMS").write_text("".join(sums), encoding="ascii", newline="\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", help="Require the exact v-prefixed Cargo version")
    parser.add_argument("--artifacts", type=Path, help="Directory of unpacked Actions artifacts")
    parser.add_argument("--output-dir", type=Path, default=Path("bundle"), help="New bundle directory")
    args = parser.parse_args()
    try:
        validate(VERSION, args.tag)
        if args.artifacts:
            bundle(args.artifacts, args.output_dir)
    except (OSError, ValueError) as error:
        parser.error(str(error))
