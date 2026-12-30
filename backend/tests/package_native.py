"""Package a trusted native release build and test the extracted executable."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
import tomllib
import zipfile

from compatibility import REST, ROOT, TESTS, binary_path


def output(*command):
    return subprocess.check_output(command, text=True, timeout=15, env=dict(os.environ, LC_ALL="C")).strip()


def inspect_binary(binary):
    if sys.platform == "darwin":
        machine = output("lipo", "-archs", binary)
        lines = output("otool", "-L", binary).splitlines()[1:]
        deps = [line.strip().split(" (", 1)[0] for line in lines]
        if any(not lib.startswith(("/usr/lib/", "/System/Library/")) for lib in deps):
            raise SystemExit(f"Non-system macOS dependency: {deps}")
        system = "macos"
    elif sys.platform == "linux":
        info = output("readelf", "-h", "-d", binary)
        machine = re.search(r"Machine:\s*(.+)", info)[1]
        deps = re.findall(r"\(NEEDED\).*?\[(.+?)\]", info)
        if "not found" in output("ldd", binary):
            raise SystemExit("Unresolved Linux library")
        system = "linux"
    elif sys.platform == "win32":
        tool = shutil.which("llvm-readobj") or Path(os.environ["ProgramFiles"]) / "LLVM/bin/llvm-readobj.exe"
        info = output(tool, "--file-headers", "--coff-imports", binary)
        machine = "x86_64" if "IMAGE_FILE_MACHINE_AMD64" in info else ""
        deps = re.findall(r"(?im)^\s*Name: (\S+\.dll)\s*$", info)
        for lib in deps:
            if lib.lower().startswith(("vcruntime", "msvcp", "concrt")):
                raise SystemExit(f"Unexpected Visual C++ runtime dependency: {lib}; rebuild with +crt-static")
        system = "windows"
    else:
        raise SystemExit(f"Unsupported system: {sys.platform}")
    arch = {"arm64": "arm64", "AArch64": "arm64", "x86_64": "x64", "Advanced Micro Devices X86-64": "x64"}.get(machine)
    if not arch or not deps:
        raise SystemExit(f"Unsupported architecture or missing dependency information: {binary}")
    return f"{system}-{arch}", sorted(set(deps))


def portable_metadata(entry):
    entry.uid = entry.gid = 0
    entry.uname = entry.gname = ""
    entry.mode = 0o755 if entry.name.endswith("/azemu") else 0o644
    return entry


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output-dir", type=Path, default=ROOT / "target/dist")
    dest = parser.parse_args().output_dir.resolve()
    binary = binary_path("release")
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    if output(binary, "--version") != f"azemu {version}":
        parser.error(f"expected azemu {version}; rebuild with cargo build --release --locked")
    target, deps = inspect_binary(binary)
    stem = f"azemu-{version}-{target}"
    name = "azemu.exe" if os.name == "nt" else "azemu"
    with TemporaryDirectory(prefix="azemu package ") as tmp:
        root = Path(tmp)
        files = [(binary, f"{stem}/{name}"), (ROOT.parent / "LICENSE", f"{stem}/LICENSE")]
        if os.name == "nt":
            archive = root / f"{stem}.zip"
            with zipfile.ZipFile(archive, "w", zipfile.ZIP_DEFLATED) as package:
                for source, member in files:
                    package.write(source, member)
        else:
            archive = root / f"{stem}.tar.gz"
            with tarfile.open(archive, "w:gz", dereference=True) as package:
                for source, member in files:
                    package.add(source, member, filter=portable_metadata)
        unpacked = root / "extracted"
        shutil.unpack_archive(archive, unpacked)
        executable = unpacked / stem / name
        if output(executable, "--version") != f"azemu {version}":
            raise SystemExit("Extracted binary version mismatch")
        env = dict(os.environ, AZEMU_BIN=str(executable), PYTHONPATH=str(TESTS))
        checks = [spec.replace(".py ", ".") for spec in REST.values()]
        subprocess.run([sys.executable, "-B", "-m", "unittest", *checks, "portal.Portal.test_assets_and_config"],
                       cwd=unpacked, env=env, check=True, timeout=60)
        dest.mkdir(parents=True, exist_ok=True)
        path = Path(shutil.copyfile(archive, dest / archive.name))
        print(json.dumps(dict(archive=str(path), binary_bytes=executable.stat().st_size,
                              archive_bytes=path.stat().st_size, dependencies=deps)))


if __name__ == "__main__":
    main()
