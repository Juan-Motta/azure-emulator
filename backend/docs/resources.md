# Local resource measurements · v0.9 phase 6

The table below preserves the phase 6 baseline. See [phase 8 measurements](v0.9.md#resource-measurements) for the 0.9.0 release build.

Run [resource_bench.py](../tests/resource_bench.py) from `backend/` with Python 3.11+ (without `-O`). See [native platform checks](compatibility.md#native-platform-checks-phase-7) for macOS, Linux and Windows setup and verification status. The probe starts a fresh process per workload on dynamic loopback ports, without the portal. It neither installs packages nor changes the emulator.

```sh
cargo build --release --locked
export AZEMU_BIN="$PWD/target/release/azemu"
python3 -B tests/resource_bench_test.py
python3 -B tests/resource_bench.py --service blob
python3 -B tests/resource_bench.py --service event-grid --iterations 1000

# In the Python environment from the compatibility checks:
python3 -B tests/resource_bench.py --iterations 1000 --output json > resources.json
```

The default is 100 timed operations per service. The [Event Grid workload](v1.1.md#resource-measurements) publishes one event with a 1 KiB data string per HTTPS request to a topic without subscriptions. It checks the persisted event count after shutdown, including the warm-up. Storage needs only the standard library. HTTPS workloads also need OpenSSL; Cosmos and Service Bus use the Python packages from the [compatibility setup](compatibility.md).

Both formats include the selected binary's `--version` output (`emulator` in JSON). Check it before comparing builds. The version check runs before timing and has a 10-second limit. Identity application creation and receipt of the complete endpoint JSON each have a 30-second limit.

On Unix, SIGINT or SIGTERM stops the server and removes its temporary state. A server that ignores SIGTERM for two seconds is killed and the measurement fails. On Windows the runner reads counters before terminating the server and cleaning up its temporary state. A failed workload exits nonzero without a partial report.

## Local baseline

macOS 27.2 arm64, release binary reporting 0.8.0, Python 3.14.10, azure-cosmos 4.17.2 and azure-servicebus 7.15.0. Each cell is the median of three separate runs of 1,000 timed operations per row, rounded for display. Linux was not measured.

| Service and operation | Startup ms | Peak RSS MiB | CPU ms | Ops/s | p50 ms | p95 ms |
|---|---:|---:|---:|---:|---:|---:|
| Blob · GET 1 KiB | 7.31 | 7.08 | 107.5 | 4,994 | 0.190 | 0.273 |
| Queue · peek one message | 7.22 | 7.48 | 131.2 | 4,670 | 0.201 | 0.286 |
| Table · point GET | 8.17 | 7.34 | 127.5 | 4,718 | 0.201 | 0.289 |
| App Configuration · GET setting | 8.00 | 8.02 | 112.1 | 5,049 | 0.174 | 0.323 |
| Key Vault · GET secret | 7.98 | 7.91 | 97.5 | 5,738 | 0.162 | 0.256 |
| Identity · issue token | 91.39 | 8.83 | 699.6 | 1,279 | 0.770 | 0.921 |
| Cosmos · Gateway point read | 10.15 | 8.58 | 150.6 | 1,216 | 0.800 | 1.106 |
| Service Bus · acknowledged AMQP send | 10.05 | 8.30 | 188.9 | 2,477 | 0.393 | 0.529 |

## How to compare runs

- **Process scope:** Blob is always on. Each other row enables one additional listener. These are whole-process figures, not incremental service costs. Do not add rows together.
- **Startup:** from process launch to the parsed endpoint JSON, including fresh state initialization and Cosmos fixture loading. Temporary certificates and the identity application are prepared before launch. This is not a cold OS cache test.
- **Peak RSS and CPU:** Unix uses `wait4` for that server PID through shutdown. Windows uses PowerShell `Get-Process` for the same PID immediately before shutdown: `peak_rss_mib` is peak working set and `cpu_ms` is total processor time. Very short runs can report zero CPU ticks. Both include setup and warm-up, not the Python client or certificate generator. Compare equal iteration counts on the same OS.
- **Throughput and latency:** one untimed operation, then serial requests on a reused client. Ops/s is the inverse mean request duration; p50 is the median and p95 uses nearest rank. These include local client and protocol costs. Reads reuse a single value; Service Bus accumulates messages, and identity requests a fresh token each time.

Compare the same operation on the same host and build profile. These samples are not saturation tests, memory leak tests or release thresholds.
