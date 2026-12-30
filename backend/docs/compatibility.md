# Compatibility runner · v0.9

See the [phase 8 validation report](v0.9.md) for the exact package versions and results against azemu 0.9.0.

For phase 6, run the separate [resource probe](resources.md). Compatibility check durations include client startup and are not server benchmarks.

[compatibility.py](../tests/compatibility.py) runs 24 SDK checks sequentially: eight services in Python, JavaScript and .NET. It uses the Python standard library and does not install packages or build azemu. It is a development tool, not part of the Rust executable.

## Native platform checks (phase 7)

The v1.0 [packaging checks](distribution.md) extend this matrix. Phase 7 results below predate archive testing.

Use the full checkout (the binary embeds the frontend). From `backend/`, use stable Rust, a native C/C++ toolchain, CMake, Python 3.11+ and OpenSSL on PATH. On Windows use the MSVC toolchain and Windows PowerShell for the resource probe. No Azure account, SDK installation or cloud deployment is required for these checks.

Build and test on the target OS:

```sh
cargo build --release --locked
cargo test --release --locked
```

Select that same binary for every command. On macOS and Linux:

```sh
export AZEMU_BIN="$PWD/target/release/azemu"
```

On Windows (PowerShell):

```powershell
$env:AZEMU_BIN = (Resolve-Path .\target\release\azemu.exe).Path
```

Run these commands on each OS (use `python3` or `py -3` if needed):

```sh
python -B tests/compatibility_test.py
python -B tests/ephemeral.py
python -B tests/resource_bench_test.py
python -B tests/compatibility.py --quick --output json
python -B tests/resource_bench.py --service blob --iterations 100 --output json
```

The [platform workflow](../../.github/workflows/platforms.yml) runs these checks independently on each OS, manually or on pushes to `main` except Markdown-only changes. It tests startup, fixtures, isolation, the portal, HTTPS and AMQP listeners, three Storage REST contracts and the Blob resource probe. It does not run the 24 SDK cases or compare performance between hosts.

Phase 7 closed on [GitHub Actions run 52566821215](https://github.com/Juan-Motta/azure-emulator/actions/runs/52566821215) at `a5f82f2`. All three jobs passed the release build, both cleanup regressions, all three REST checks and the 100-operation Blob probe.

| Platform | Rust passed | Python passed | Python skipped |
|---|---:|---:|---:|
| macOS arm64 | 64 | 41 | 0 |
| Ubuntu x86_64 | 64 | 41 | 0 |
| Windows Server 2025 | 63 | 29 | 12 |

The Windows skips are Unix-specific checks. One Unix-only Rust test is excluded at compile time on Windows.

The matrix already runs both cleanup regressions. To isolate a failure, run these after selecting the release binary:

```sh
python -B tests/compatibility_test.py Compatibility.test_timeout_removes_temporary_data_and_stops_descendants
python -B tests/ephemeral.py Startup.test_repeated_cleanup_after_sqlite_write
```

On timeout or cancellation, the compatibility runner stops the probe's Unix process group or calls Windows `taskkill.exe /T /F` for the probe PID. If that command fails or exceeds five seconds, the runner stops the wrapper and warns on stderr that descendants may remain. The timeout test checks that a descendant's loopback listener closes and temporary data is removed. Unix signal and executable-script tests remain POSIX-only.

The SQLite regression runs ten fresh `start --ephemeral --run` commands. Each writes a Table entity, exits immediately with code 23 and checks that azemu preserves the code and removes its temporary directory. This tests normal shutdown, not forced Windows process termination.

## Quick start

Run from `backend/` with Python 3.11+:

```sh
cargo build --locked
python3 -B tests/compatibility.py --quick
python3 -B tests/compatibility.py --quick --service blob --output json
```

Quick mode covers Storage only and uses signed REST requests: Blob ranges and properties, Queue lifecycle and Table lifecycle. It needs no Azure SDK and cannot be combined with `--language`. A REST pass is not an SDK result.

The runner resolves `AZEMU_BIN` once, relative to your working directory if necessary. The default is the backend's debug binary. To test a release build without copying or renaming it:

```sh
cargo build --release --locked
export AZEMU_BIN="$PWD/target/release/azemu"
python3 -B tests/compatibility_test.py
```

The individual Storage scripts also honor `AZEMU_BIN`. They retain their own loopback servers and temporary directories because several scenarios restart the same database. Running all of them against one shared ephemeral instance would change those tests.

## SDK checks

Prepare only the environments you want to use. The [existing check list](../README.md#reproduce-checks) describes the operations and packages. The JavaScript checks use Node.js HTTP diagnostics and the C# file-based apps use `#:include` (tested with Node.js 26 and .NET SDK 11). From `backend/` on Unix:

```sh
work=$(mktemp -d)
python3 -m venv "$work/v"
"$work/v/bin/python" -m pip install azure-storage-blob==12.31.1 azure-storage-queue==12.18.2 azure-data-tables==12.7.0
"$work/v/bin/python" -m pip install azure-appconfiguration==1.10.1 azure-keyvault-secrets==4.12.0 azure-identity==1.27.1
"$work/v/bin/python" -m pip install azure-cosmos==4.17.2
"$work/v/bin/python" -m pip install azure-servicebus==7.15.0
npm install --prefix "$work" --ignore-scripts @azure/storage-blob@12.34.0 @azure/storage-queue@12.32.0 @azure/data-tables@13.3.2
export NODE_PATH="$work/node_modules"
npm install --prefix "$work" --ignore-scripts @azure/app-configuration@1.13.2 @azure/keyvault-secrets@4.12.0 @azure/identity@4.14.1
npm install --prefix "$work" --ignore-scripts @azure/cosmos@4.10.4
npm install --prefix "$work" --ignore-scripts @azure/service-bus@7.10.0
for service in blob queue table identity/client cosmos/client service_bus/client; do dotnet restore "tests/$service.cs"; done

"$work/v/bin/python" -B tests/compatibility.py
"$work/v/bin/python" -B tests/compatibility.py --service queue --language python
"$work/v/bin/python" -B tests/compatibility.py --language javascript
"$work/v/bin/python" -B tests/compatibility.py --language dotnet --output json > "$work/dotnet.json"
```

The setup commands access public registries. Keep the same .NET environment for restore and execution: the runner never restores packages. Storage uses `dotnet run --no-restore`; the shared HTTPS and AMQP launcher builds the client with `--no-restore` in a temporary output directory before starting azemu. Package versions come from Python distribution metadata, the resolved Node package and the pinned C# file directive, respectively.

## Storage retries and concurrency (phase 2)

Each of the nine SDK checks now runs the lifecycle, retry and concurrency assertions. Use azemu 0.8.0 or a newer build with deterministic Storage faults. The runner still emits one row per service and language. A passing SDK row requires all three checks; `--quick` remains REST only.

**Retry control.** A fresh ephemeral listener rejects the first four authenticated requests with HTTP 503. Each script makes three separate create calls against the same resource. Only the SDK retries a call.

| Create call | Allowed retries | Required HTTP responses | SDK result |
| --- | ---: | --- | --- |
| Retries disabled | 0 | 503 | Error |
| Budget exhausted | 1 | 503 → 503 | Error |
| Recovery | 1 | 503 → 201 | Success |

A direct 201 is not a recovery. The checks record only status codes during each call, using a Python requests transport, Node's `http.client.response.finish` channel and a .NET per-retry policy. Keep `storage_sdk.py`, `storage_retry.cjs` and `StorageRetry.cs` beside their respective scripts when copying tests. Python uses a separate listener for retries to preserve its restart checks.

| Service | Concurrent operations in every SDK | Required outcome |
| --- | --- | --- |
| Blob | Two create-only uploads to one blob with different bytes | Exactly one succeeds, the other gets 409, and a download matches the successful write. |
| Queue | Two receivers compete for one message | Exactly one receives it with dequeue count 1. The lifecycle then checks visibility and deletion. |
| Table | Two merges use the same original ETag and different values | Exactly one succeeds, the other gets 412, and a read returns the winning value. |

The scripts accept either winner. These are correctness checks with two competing operations, not a throughput benchmark. The runner executes SDK scripts sequentially; concurrency is inside each script.

**Local evidence:** three consecutive matrices passed on macOS arm64 using azemu 0.8.0 and the nine [listed SDK versions](../README.md#reproduce-checks). All nine scripts rejected each negative control: one injected failure allowed the second call to succeed, three gave a direct 201 on the last call, and five exhausted the final retry. These checks cover failures before a write, not a lost response after a commit.

## Configuration and local identity (phase 3)

Run a single check or all three languages for one service:

```sh
"$work/v/bin/python" -B tests/compatibility.py --service app-config --language python
"$work/v/bin/python" -B tests/compatibility.py --service vault --language javascript
"$work/v/bin/python" -B tests/compatibility.py --service identity --output json
```

Each configuration, vault or identity row needs OpenSSL and all three [SDK packages](v0.7.md) for the selected language because the clients share imports. Before starting the service, the runner checks Python distribution metadata, resolves the three npm packages in one Node process or builds the restored .NET client. The report names the primary package for that service. Restore the shared .NET client once with `dotnet restore tests/identity/client.cs`. No Azure account, saved credentials or system trust changes are required.

| Service | Required behavior in each language |
| --- | --- |
| `app-config` | Write and read a setting, update with the current ETag, reject a stale write with 412 and confirm the updated value survived. |
| `vault` | Rotate a secret, read the latest value and retrieve the original value by version. |
| `identity` | Obtain distinct tokens for Vault and App Configuration, check the Vault token's JWT shape and five-minute lifetime, read and write both services and reject a wrong client secret with `invalid_client`. |

The [shared launcher](../tests/sdk_server.py) creates a temporary CA, application and data directory per row. It starts azemu on dynamic loopback ports and passes the credential to the selected client through its environment. The SDK process inherits existing proxy exclusions plus `127.0.0.1` and `localhost` in both `NO_PROXY` and `no_proxy`. This does not change the parent environment or disable TLS verification. No row depends on another language's data. The [full identity suite](v0.7.md) separately checks signatures, audience rejection, RBAC and restart. The matrix does not replace it.

**Phase 3 closed locally:** all 18 SDK rows and 13 runner tests passed on macOS arm64 with azemu 0.8.0. All nine HTTPS rows also passed with an unreachable HTTPS proxy. Negative controls confirmed that missing secondary Python and npm packages and missing NuGet restore assets produce `unavailable`, not service failures. The standalone identity suite also passed.

## Cosmos DB for NoSQL (phase 4)

Run all three Cosmos clients, or select one without installing the other languages:

```sh
"$work/v/bin/python" -B tests/compatibility.py --service cosmos --output json
python3 -B tests/compatibility.py --service cosmos --language javascript
```

Use OpenSSL and the selected [Cosmos client](cosmos.md#reproduce-both-sdk-checks): `azure-cosmos==4.17.2`, `@azure/cosmos@4.10.4` or `Microsoft.Azure.Cosmos@3.65.0` with `Newtonsoft.Json@13.0.3`. For .NET, restore `tests/cosmos/client.cs` first. No Azure Identity SDK, application registration or cloud credentials are required.

Each row starts a fresh HTTPS Gateway with [the same fixture](../tests/cosmos/fixtures.json). It checks:

- Account discovery and HTTP 401 for an incorrect key on the account request itself. No resource operations run with the incorrect key.
- Point reads of ID `same` from tenants `a` and `b`, with distinct expected values.
- A conditional replacement must return a nonempty ETag different from the original. Reusing the original must fail with 412. The next read must match both the new ETag and the winning value. Deletion must be followed by 404.
- For parameterized SQL in tenant `a`, each page may contain at most one item. A continuation is required until both prices (10 and 20) have been read. An empty page with a continuation is valid. A separate cross-partition query must return 20 and 30.

These independent checks complement the [shared resource scenario](../tests/cosmos/resources.py), which still covers restart, concurrent writes, data exchange between languages and cascade deletion. They do not test Direct mode or production throughput.

**Phase 4 closed locally:** all 21 SDK rows and 14 runner tests passed on macOS arm64 with azemu 0.8.0. The three Cosmos clients also passed with an empty initial page followed by matching results.

Temporary HTTP controls verified that each client rejects an incorrect key accepted at discovery, an oversized page, a missing continuation, an unchanged replacement ETag and a replacement ETag that disagrees with the next read. The assertions live in the SDK clients; normal runs need no proxy.

## Service Bus (phase 5)

Run all three AMQP clients or filter by language:

```sh
"$work/v/bin/python" -B tests/compatibility.py --service service-bus --output json
python3 -B tests/compatibility.py --service service-bus --language javascript
```

Install only the selected SDK: `azure-servicebus==7.15.0`, `@azure/service-bus@7.10.0` or `Azure.Messaging.ServiceBus@7.21.0`. For .NET, run `dotnet restore tests/service_bus/client.cs` first.

Each row starts a separate, ephemeral broker on a dynamic loopback port with an [empty queue and two subscriptions](../tests/service_bus/fixtures.json). No fixed port, management listener, Azure account or certificate setup is required. AMQP is unencrypted; use only local test data.

| Scenario | Expected result |
| --- | --- |
| Authentication and queues | Reject a wrong key, send and complete a message, skip an expired message and consume with ReceiveAndDelete. |
| PeekLock and dead letters | Renew a lock, abandon, verify redelivery with the same sequence number, a new lock and an incremented delivery count, then read and complete the dead letter with its reason and description. |
| Topic isolation | Publish `event-1` to `events`. Dead-letter the `billing` copy, complete the independent first delivery in `audit`, then verify ID `event-1`, body `created` and reason `Review` before completing the billing dead letter. |

After settlement each SDK requests one more message from both subscriptions and both DLQs, with a 500 ms wait per receiver. Any extra delivery fails the check. This verifies the isolated, single-publication scenario, not a general exactly-once delivery guarantee.

Python additionally checks four competing consumers. The [restart scenario](../tests/service_bus/restart.py) separately covers crash recovery, delivery limits and optional cross-language interoperability. The matrix does not run the real-time lock-expiry or administration scenarios.

**Phase 5 closed locally:** all 24 SDK rows and 15 runner tests passed on macOS arm64 with azemu 0.8.0. The three Service Bus filters also passed concurrently. Each SDK rejected five negative controls: a duplicate in either subscription, an extra message in either DLQ and a billing dead letter with the expected ID and reason but a different body. The controls used temporary brokers; the checks run on every Service Bus matrix row.

## Results

With no filters the runner selects 24 SDK scenarios. Each language selects eight services. A service and language filter select their intersection. Reports identify the binary version, OS, architecture, service, language, scenario, package, version and elapsed milliseconds. Duration includes startup and SDK overhead; it is not a latency benchmark.

- `passed`: the script exited successfully.
- `failed`: the script failed (including compilation errors) or exceeded 120 seconds. Script diagnostics go to stderr.
- `unavailable`: a required runtime or package could not be resolved, or the command could not start. The row includes a reason. For HTTPS and AMQP, this includes a missing companion SDK or .NET restore errors `NETSDK1004` and `NETSDK1064`. No compatibility claim is made.

Exit code 0 means all selected checks passed. Code 1 means at least one failed or was unavailable; the other selected checks still run. Invalid arguments or an unusable binary exit with 2 before the report. With `--output json`, stdout contains a single JSON object with `emulator`, `platform` and `results`.

## Cleanup and cancellation

Each probe receives a private temporary directory through `TMPDIR`, `TEMP` and `TMP`. The runner removes it when the probe finishes, fails or times out. Timeout and cancellation target the Unix process group or the Windows process tree, with the [Windows fallback described above](#native-platform-checks-phase-7). Detached processes and files written outside the temporary directory are not covered.

Ctrl+C (exit 130) and SIGTERM (exit 143 on Unix) abort the run without a final report. A timeout or launch failure affects only that row: the runner continues and emits the complete report.

**Phase 1 closed locally.** The nine existing scripts passed on macOS arm64 against azemu 0.8.0. The [runner tests](../tests/compatibility_test.py) cover filtering, JSON, unavailable runtimes, launch failures, failed checks, timeout cleanup and Unix cancellation. This does not certify full Azure parity, retries across all SDKs, other platforms or services outside Storage.
