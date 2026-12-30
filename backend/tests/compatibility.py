"""Run local Azure SDK and Storage REST checks against one azemu binary. No SDK installation."""
import argparse
from contextlib import suppress
from importlib import metadata
import json
import os
from pathlib import Path
import platform
from shutil import which
import signal
import subprocess
import sys
import tempfile
from time import perf_counter

TESTS = Path(__file__).resolve().parent
ROOT = TESTS.parent
REST = {
    "blob": "rest.py BlobContract.test_ranges_and_properties",
    "queue": "queue_rest.py QueueTests.test_lifecycle",
    "table": "table_rest.py Tables.test_lifecycle",
}
# Python distribution, npm package, .NET package
CASES = {
    "blob": ("azure-storage-blob", "@azure/storage-blob", "Azure.Storage.Blobs"),
    "queue": ("azure-storage-queue", "@azure/storage-queue", "Azure.Storage.Queues"),
    "table": ("azure-data-tables", "@azure/data-tables", "Azure.Data.Tables"),
    "app-config": ("azure-appconfiguration", "@azure/app-configuration", "Azure.Data.AppConfiguration"),
    "vault": ("azure-keyvault-secrets", "@azure/keyvault-secrets", "Azure.Security.KeyVault.Secrets"),
    "identity": ("azure-identity", "@azure/identity", "Azure.Identity"),
    "cosmos": ("azure-cosmos", "@azure/cosmos", "Microsoft.Azure.Cosmos"),
    "service-bus": ("azure-servicebus", "@azure/service-bus", "Azure.Messaging.ServiceBus"),
}
IDENTITY_SERVICES = ("app-config", "vault", "identity")
LANGUAGES = ("python", "javascript", "dotnet")
TIMEOUT = 120


def binary_path(profile="debug"):
    name = "azemu.exe" if sys.platform == "win32" else "azemu"
    return Path(os.environ.get("AZEMU_BIN", ROOT / "target" / profile / name)).resolve()


def prepare(service, language, quick):
    if quick:
        return [sys.executable, "-B", *REST[service].split()], None, None
    python, npm, dotnet = CASES[service]
    client = "identity" if service in IDENTITY_SERVICES else service.replace("-", "_")
    name = service if service in REST else f"{client}/client"
    required = IDENTITY_SERVICES if service in IDENTITY_SERVICES else [service]
    if language == "python":
        script = f"{name}_sdk.py" if service in ("queue", "table") else f"{name}.py"
        versions = {key: metadata.version(CASES[key][0]) for key in required}
        return [sys.executable, "-B", script], python, versions[service]
    if language == "javascript":
        packages = [CASES[key][1] for key in required]
        inspect = """
        for (const name of process.argv.slice(1)) {
          try { console.log(require(name + "/package.json").version); }
          catch { console.error(name); process.exit(1); }
        }
        """
        result = subprocess.run(["node", "-e", inspect, *packages], cwd=(TESTS / name).parent,
                                capture_output=True, text=True, timeout=30 if os.name == "nt" else 10)
        versions = result.stdout.splitlines()
        if result.returncode or len(versions) != len(packages):
            missing = result.stderr.strip()
            raise OSError(f"Cannot resolve {missing}" if missing in packages else "Node package lookup failed")
        return ["node", f"{name}.cjs"], npm, versions[packages.index(npm)]
    script = TESTS / f"{name}.cs"
    prefix = f"#:package {dotnet}@"
    for line in script.read_text().splitlines():
        if line.startswith(prefix):
            command = ["dotnet", str(script)] if service not in REST else [
                "dotnet", "run", "--no-restore", "--file", str(script)]
            return command, dotnet, line.removeprefix(prefix)
    raise OSError(f"Missing {dotnet} package directive in {script.name}")


def stop_probe(proc):
    if sys.platform != "win32":
        with suppress(ProcessLookupError):
            os.killpg(proc.pid, signal.SIGKILL)
        return

    # Stop descendants before the wrapper exits and loses its process tree.
    try:
        taskkill = Path(os.environ["SystemRoot"]) / "System32" / "taskkill.exe"
        subprocess.run([str(taskkill), "/PID", str(proc.pid), "/T", "/F"],
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=5, check=True)
    except (KeyError, OSError, subprocess.SubprocessError) as error:
        proc.kill()
        print(f"Could not confirm Windows process tree cleanup: {error}", file=sys.stderr)


def run_probe(command, binary):
    # The runner owns the directory even if a probe cannot run its own cleanup.
    with tempfile.TemporaryDirectory(prefix="azemu-check-") as tmp:
        env = dict(os.environ, AZEMU_BIN=str(binary), TMPDIR=tmp, TEMP=tmp, TMP=tmp)
        env.pop("PYTHONOPTIMIZE", None)  # The existing SDK probes use assertions.
        with subprocess.Popen(command, cwd=TESTS, env=env, stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, start_new_session=os.name == "posix") as proc:
            try:
                output, _ = proc.communicate(timeout=TIMEOUT)
                return proc.returncode, output
            finally:
                if proc.returncode is None:
                    stop_probe(proc)


def check(service, language, quick, binary):
    row = dict(service=service, language=language, scenario="rest" if quick else "sdk")
    start = perf_counter()
    try:
        command, package, version = prepare(service, language, quick)
        row.update(package=package, version=version)
        if service not in REST:
            tools = (command[0],) if service == "service-bus" else (command[0], "openssl")
            for tool in tools:
                if not which(tool):
                    raise FileNotFoundError(f"{tool} not found")
            command = [sys.executable, "-B", "sdk_server.py", service, *command]
        code, output = run_probe(command, binary)
        if code and service not in REST and language == "dotnet":
            if code == 127:
                raise OSError(output.decode(errors="replace").strip() or "Cannot launch dotnet")
            for error in (b"NETSDK1004", b"NETSDK1064"):
                if error in output:
                    script = Path(command[-1]).relative_to(TESTS)
                    raise OSError(f"{error.decode()}: run dotnet restore tests/{script.as_posix()}")
        row.update(status="passed" if code == 0 else "failed", exit_code=code)
        if code:
            print(output.decode(errors="replace").strip(), file=sys.stderr)
    except subprocess.TimeoutExpired as error:
        row.update(status="failed", reason=f"timeout after {error.timeout} seconds")
    except (metadata.PackageNotFoundError, OSError, subprocess.SubprocessError) as error:
        row.update(status="unavailable", reason=str(error))
    row["duration_ms"] = round((perf_counter() - start) * 1000, 2)
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--service", choices=CASES, help="run only one service")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--language", choices=LANGUAGES, help="run only one SDK language")
    mode.add_argument("--quick", action="store_true", help="run one REST check per Storage service instead of SDKs")
    parser.add_argument("--output", choices=("text", "json"), default="text")
    args = parser.parse_args()
    if args.quick and args.service and args.service not in REST:
        parser.error("--quick only supports Storage")
    binary = binary_path()
    try:
        version = subprocess.check_output([binary, "--version"], text=True, timeout=10).strip()
    except (OSError, subprocess.SubprocessError) as error:
        parser.error(f"check AZEMU_BIN ({binary}): {error}")
    services = [args.service] if args.service else (REST if args.quick else CASES)
    languages = [args.language] if args.language else LANGUAGES
    if args.quick:
        languages = ["python"]
    results = []
    system = f"{platform.system()} {platform.machine()}"
    if args.output == "text":
        print(version, system, flush=True)
    for service in services:
        for language in languages:
            row = check(service, language, args.quick, binary)
            results.append(row)
            if args.output == "text":
                detail = row.get("reason") or (f"{row['package']} {row['version']}" if row["package"] else "REST")
                print(service, language, row["status"], detail, f"{row['duration_ms']} ms", flush=True)
    if args.output == "json":
        print(json.dumps(dict(emulator=version, platform=system, results=results)))
    return int(any(row["status"] != "passed" for row in results))


def cancel(signum, _frame):
    raise SystemExit(128 + signum)


if __name__ == "__main__":
    signal.signal(signal.SIGINT, cancel)
    signal.signal(signal.SIGTERM, cancel)
    sys.exit(main())
