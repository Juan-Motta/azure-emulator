"""Install azemu from a GitHub Release or an unpacked release-bundle."""
import argparse
import hashlib
from pathlib import Path
import platform
import re
import shlex
import shutil
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory
from urllib.request import urlopen
import zipfile

RELEASES = "https://github.com/Juan-Motta/azure-emulator/releases"
EXE = "azemu.exe" if sys.platform == "win32" else "azemu"


def target(system, machine):
    os_name = {"Darwin": "macos", "Linux": "linux", "Windows": "windows"}.get(system)
    cpu = {"x86_64": "x64", "amd64": "x64", "arm64": "arm64", "aarch64": "arm64"}.get(machine.lower())
    if not os_name or not cpu or (os_name == "windows" and cpu != "x64"):
        raise ValueError(f"Unsupported platform: {system} {machine}")
    return f"{os_name}-{cpu}" + (".zip" if os_name == "windows" else ".tar.gz")


def start_command(path, windows):
    if windows:
        executable = "& '" + path.replace("'", "''") + "'"
    else:
        executable = shlex.quote(path)
    return f"{executable} start --portal --ephemeral"


def fetch(folder, version, name):
    if folder is not None:
        try:
            return (folder / name).open("rb")
        except (FileNotFoundError, NotADirectoryError) as error:
            raise ValueError(f"Missing {name}. Point --from-dir to the extracted release-bundle "
                             "folder containing SHA256SUMS and the native archive.") from error
    path = f"download/v{version}" if version else "latest/download"
    return urlopen(f"{RELEASES}/{path}/{name}", timeout=60)


def unpack(archive, binary):
    # Never extract paths supplied by the archive into the user's bin directory.
    member = archive.name.removesuffix(".tar.gz").removesuffix(".zip") + "/" + EXE
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as z, z.open(member) as source, binary.open("wb") as out:
            shutil.copyfileobj(source, out)
    else:
        with tarfile.open(archive, "r:gz") as tar:
            entry = tar.getmember(member)
            if not entry.isfile():
                raise ValueError("Expected a regular executable")
            with tar.extractfile(entry) as source, binary.open("wb") as out:
                shutil.copyfileobj(source, out)
        binary.chmod(0o755)
    if not binary.stat().st_size:
        raise ValueError("Empty executable")


def install(dest, folder, version, force):
    suffix = target(platform.system(), platform.machine())
    output = dest / EXE
    if output.is_symlink() or (output.exists() and not force):
        raise ValueError(f"Refusing to replace {output}. Remove symlinks or use --force for updates.")
    semver = r"[0-9]+\.[0-9]+\.[0-9]+(?:-[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*)?"
    if version is not None and not re.fullmatch(semver, version):
        raise ValueError("Expected a version such as 1.0.0 or 1.0.0-rc.1")
    with fetch(folder, version, "SHA256SUMS") as stream:
        manifest = stream.read().decode("ascii")
    matches = re.findall(rf"^([a-f0-9]{{64}})  azemu-({semver})-{re.escape(suffix)}\r?$", manifest, re.M)
    if len(matches) != 1 or (version and matches[0][1] != version):
        raise ValueError(f"Expected one matching SHA-256 checksum for {suffix}")
    expected, version = matches[0]
    dest.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=dest) as tmp:
        archive = Path(tmp) / f"azemu-{version}-{suffix}"
        with fetch(folder, version, archive.name) as source, archive.open("wb") as out:
            shutil.copyfileobj(source, out)
        with archive.open("rb") as source:
            if hashlib.file_digest(source, "sha256").hexdigest() != expected:
                raise ValueError("SHA-256 mismatch; installation cancelled")
        binary = Path(tmp) / EXE
        unpack(archive, binary)
        try:
            reported = subprocess.check_output(
                [binary.absolute(), "--version"], cwd=tmp, stdin=subprocess.DEVNULL, timeout=10)
        except (OSError, subprocess.SubprocessError) as error:
            raise ValueError(f"Cannot run azemu --version on this system: {error}") from error
        if reported.strip() != f"azemu {version}".encode():
            raise ValueError(f"Expected azemu {version} from --version; installation cancelled")
        if force:
            binary.replace(output)
        else:
            output.hardlink_to(binary)  # Fail if another installer won the race.
    print(f"Installed azemu {version} at {output}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, epilog="Requires Python 3.11+. "
                                     "Use trusted packages only: runs azemu --version before installation. "
                                     "Does not start the server.")
    source = parser.add_mutually_exclusive_group()
    source.add_argument("--version", help="Exact version without v (default: latest stable)")
    source.add_argument("--from-dir", type=Path, help="Extracted release-bundle with SHA256SUMS and the archive")
    parser.add_argument("--bin-dir", type=Path, default=Path.home() / ".local/bin", help="Default: ~/.local/bin")
    parser.add_argument("--force", action="store_true", help="Replace an existing executable")
    args = parser.parse_args()
    if sys.version_info < (3, 11):
        parser.error("Use Python 3.11 or newer, or extract the native archive without the installer.")
    try:
        install(args.bin_dir, args.from_dir, args.version, args.force)
    except (OSError, ValueError, KeyError, EOFError, tarfile.TarError, zipfile.BadZipFile) as error:
        parser.error(str(error))
    command = start_command(str((args.bin_dir / EXE).absolute()), sys.platform == "win32")
    print(f"Try Storage with temporary data:\n  {command}\n"
          "Open the fourth URL (portal). Ctrl+C stops the server and discards the data.\n"
          "To keep data in .azemu, run from your project without --ephemeral.", file=sys.stderr)
