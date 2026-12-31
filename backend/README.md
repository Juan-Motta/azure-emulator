# azemu

A development-only Azure emulator for small block blobs, queues, tables, App Configuration key-values and Key Vault secrets, plus Cosmos DB for NoSQL and persistent Service Bus queues. Event Grid Basic supports custom topics, filtered webhooks and dead letters in Blob Storage. Blob starts by default; opt into Queue and Table individually or use `--portal` for all three.

## First run

[Start without Rust](../README.md#try-storage-without-saving-data) or, from `backend/` with a Rust 2024 toolchain and the [native build prerequisites](docs/compatibility.md#native-platform-checks-phase-7), try the sample workspace:

```sh
cargo run --locked -- start --portal --ephemeral --fixtures examples/fixtures.json
```

Open the fourth URL. Look for `documents/hello.txt` in Blob Storage, two messages in `orders` and one row in `Customers`. Ctrl+C stops the session. [Keep data or change ports](docs/distribution.md#first-run).

## Guides

- [Docker and Compose](docs/distribution.md#docker-and-compose) · run the portal and Storage from a native Linux archive
- [Install azemu](docs/distribution.md#install-azemu) · macOS, Linux and Windows, from a release or offline bundle
- [Native packages and releases](docs/distribution.md) · verify SHA-256 checksums, run a portable archive or prepare a release
- [v1.1 integrated validation](docs/v1.1.md) · Event Grid publishers, recovery, mixed-service restart and resource measurements
- [v1.0 integrated validation](docs/v1.0.md) · installation lifecycle, 24 SDK scenarios, regressions and resource usage
- [v0.9 integrated validation](docs/v0.9.md) · SDK versions, regression results and resource measurements
- [Compatibility runner](docs/compatibility.md) · three Storage REST checks and 24 SDK checks across Python, JavaScript and .NET
- [Resource measurements](docs/resources.md) · startup, peak RSS, CPU and request timings for eight local workloads
- [Native platform checks](docs/compatibility.md#native-platform-checks-phase-7) · macOS, Linux and Windows commands and verification status
- [v0.8 integrated validation](docs/v0.8.md) · isolated test commands, seven-service fixtures, deterministic Storage retries and local measurements
- [Local identity](docs/identity-probe.md) · optional HTTPS authority, persistent applications, RS256 tokens, public JWKS and [local roles](docs/identity-probe.md#local-roles) for Key Vault and App Configuration
- [v0.7 integrated validation](docs/v0.7.md) · three SDK stacks, real JWT expiry, concurrent access and mixed-service recovery
- [Service Bus](docs/service-bus.md) · persistent AMQP queues, topics, subscriptions, renewable locks, TTL and dead-letter subqueues tested with three SDKs
- [v0.6 integrated validation](docs/v0.6.md) · Service Bus SDKs, concurrent publishers, lock expiry and seven-service restart
- [Event Grid Basic](docs/event-grid.md) · optional HTTPS custom topics, both event schemas, SQLite persistence, filtered webhooks and [dead letters](docs/event-grid.md#filters-and-dead-letters)
- [Cosmos DB for NoSQL](docs/cosmos.md) · optional HTTPS Gateway for databases, containers, document CRUD, basic SQL queries and an optional [visual explorer](../frontend/README.md#try-cosmos-db-for-nosql)
- [v0.5 integrated validation](docs/v0.5.md) · Cosmos SDKs, concurrent writes, restart and resource measurements
- [v0.4 integrated validation](docs/v0.4.md) · configuration, Storage and portal
- [App Configuration over HTTPS](docs/app-configuration.md) · optional, separate from the portal
- [Key Vault Secrets over HTTPS](docs/key-vault.md) · optional, plaintext test data only
- [Use Key Vault references in App Configuration](docs/app-configuration.md#key-vault-references) · latest or pinned versions
- [Key Vault and App Configuration SDK probe](docs/config-probe.md) · development example only
- [Deploy Storage from ARM JSON or Bicep](docs/deployment.md) · [v0.3 local closure and SDK results](docs/v0.3.md)
- [v0.2 local closure, accessibility and performance](docs/v0.2.md)
- [Table Storage: entities and partition queries](docs/table.md)
- [v0.1 closure and lessons](docs/v0.1.md)
- [Queue Storage: start, send and receive](docs/queue.md)
- [Architecture and tradeoffs](docs/architecture.md)
- [Blob regression tests, limits and benchmarks](docs/blob-checks.md)
- [Roadmap and compatibility gates](docs/roadmap.md)
- [Portal](../frontend/README.md)

Run Cargo commands from this directory with a Rust 2024 toolchain.

## Run an isolated test environment

Use `start --ephemeral --run <command> [args...]` to pass discovered URLs to a test process as `AZEMU_ENDPOINTS` JSON and clean up when it exits. Add `--fail-blob 2` before `--run` to test retries. See [test commands and deterministic failures](docs/testing.md#run-a-test-command).

To manage the server yourself:

```sh
cargo run --locked -- start --ephemeral --portal --output json
```

Read one JSON line for the Blob, Queue, Table and portal URLs. Each run uses a fresh temporary directory and free ports. Stop with Ctrl+C. For the contract, cleanup limits and a Python example, see [testing tools](docs/testing.md).

### Start with sample data

Run the [first-run command](#first-run) again to restore the initial data from [fixtures.json](examples/fixtures.json). See [Storage fixtures](docs/testing.md#storage-fixtures) for the JSON format and template support.

For HTTPS tests, [seed App Configuration and Key Vault](docs/testing.md#app-configuration-and-key-vault-fixtures) with settings, secrets and local references. The [Cosmos DB fixture](docs/testing.md#cosmos-db-fixtures) creates a database, a container and two documents in different partitions.

[Service Bus fixtures](docs/testing.md#service-bus-fixtures) can also preload queues and publish messages to topic subscriptions in the same temporary environment.

## Provision local Storage

```sh
cargo run --locked -- deploy examples/template.json --preview --parameters examples/local.parameters.json
cargo run --locked -- start --template examples/template.json --parameters examples/local.parameters.json --portal
```

The first command previews changes without writing. The second creates missing resources in `.azemu` and starts the portal. To provision without starting a server, omit `--preview` from the first command. With the official Bicep CLI installed, replace `examples/template.json` with `examples/main.bicep`. See [supported templates](docs/deployment.md) for the exact subset. Use the same working directory or `--data-dir` when starting the portal.

## Browse Blob, Queue and Table Storage

```sh
cargo run --locked -- start --portal
```

Open [the portal](http://127.0.0.1:8080) at the fourth printed URL. This starts Blob, Queue and Table and serves the embedded UI on loopback. Use `--portal-port 0` for an available portal port. See the [portal walkthrough](../frontend/README.md) and [listener options](docs/portal-http.md). No Node runtime is required.

## Start all three storage services without a portal

```sh
cargo run --locked -- start --queue-port 10001 --table-port 10002
```

Both optional flags work independently. See the [Table example](docs/table.md#try-a-partition-query) for the connection string.

## Start Blob Storage

```sh
cargo run --locked -- start
```

In the default text format, the first stdout line is the account URL: `http://127.0.0.1:10000/devstoreaccount1`.
Stop with Ctrl+C. The next start reuses `.azemu/blob.sqlite` relative to the working directory.
Use `--port 0` for an available port and `--data-dir PATH` for isolated data. No Azure login or Docker required.
The first build requires Cargo dependencies; the server itself does not need internet access.

Use `UseDevelopmentStorage=true` with clients that support the Azurite shortcut on the default port.
Otherwise set the connection string explicitly (adjust the port if needed):

```text
DefaultEndpointsProtocol=http;AccountName=devstoreaccount1;AccountKey=Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==;BlobEndpoint=http://127.0.0.1:10000/devstoreaccount1;
```

This is a [public development key](https://learn.microsoft.com/azure/storage/common/storage-connect-azurite).
Local processes can read and delete all emulator data. Never use production secrets or real customer data.

## Blob compatibility boundary

- Single account; create, inspect, list and delete containers. Deleting a container deletes its contents.
- Single-request BlockBlob uploads up to 8 MiB, overwrite or create-only with `If-None-Match: *`, blob HEAD, GET and DELETE with optional `If-Match`, single byte ranges, flat prefix lists with continuation markers.
- BlockBlob PUT verifies Content-MD5 (x-ms-blob-content-md5 takes precedence). Unsupported snapshot deletion and tag conditions fail without changing data. Page sizes above 5,000 are capped.
- Blob uses HTTP only. No staged blocks, SAS, Entra ID, leases, snapshots, metadata, hierarchical listing, CRC64 or full conditional/version semantics. Unsupported headers may be ignored. This is not a conformance oracle.
- The optional portal supports Blob, Queue and [Table Storage](../frontend/README.md#try-table-storage). Add `--portal` to the [Cosmos TLS command](docs/cosmos.md#start) to include Cosmos DB. Add `--service-bus-port 5672` to a portal start command for the [Service Bus explorer](../frontend/README.md#try-service-bus).

## Reproduce checks

From `backend/`, run the local checks with Rust and Python 3.11+:

```sh
cargo test --locked
cargo build --locked
python3 tests/rest.py -v
python3 -B tests/queue_rest.py -v
python3 -B tests/table_rest.py -v
python3 -B tests/deployment.py -v
python3 -B tests/bicep.py -v  # compiler-dependent checks require Bicep CLI
python3 -B tests/portal.py -v
```

Run `python3 -B tests/compatibility.py --quick` for three REST smoke tests without Azure SDKs. See the [compatibility runner](docs/compatibility.md) for SDK setup and JSON reports.

Run `python3 -B tests/compatibility.py --service service-bus` for [queue and topic checks](docs/compatibility.md#service-bus-phase-5) on isolated AMQP ports.

Run `python3 -B tests/compatibility.py --service cosmos` for the three [Cosmos DB Gateway checks](docs/compatibility.md#cosmos-db-for-nosql-phase-4). Each client gets a fresh fixture and can run independently.

The nine [configuration and identity checks](docs/compatibility.md#configuration-and-local-identity-phase-3) cover App Configuration, Key Vault Secrets and local identity. For example, run `python3 -B tests/compatibility.py --service identity --language python` after SDK setup.

All nine Storage SDK checks verify [retry exhaustion, recovery and concurrent operations](docs/compatibility.md#storage-retries-and-concurrency-phase-2) using the fault injection introduced in azemu 0.8.0. Recovery requires an observed 503 followed by 201 in one SDK call. The scripts honor `AZEMU_BIN` and use the debug build by default. See [release validation](docs/v0.3.md#sdk-compatibility) for the isolated release setup. Each script starts its own emulator on
an available loopback port and removes its temporary storage on exit.

| Command | Tested dependency | Scenario |
| --- | --- | --- |
| `python3 tests/blob.py` | azure-storage-blob 12.31.1 | Restart, pagination, duplicate handling, wrong key, empty blob, ranges and deletion |
| `node tests/blob.cjs` | @azure/storage-blob 12.34.0 | Create, upload, list, download and delete |
| `dotnet run --file tests/blob.cs` | Azure.Storage.Blobs 12.30.2 | Create, upload, list, compare bytes from DownloadContentAsync and OpenReadAsync, then verify deletion |
| `python3 -B tests/queue_sdk.py` | azure-storage-queue 12.18.2 | Queue lifecycle, pagination and restart |
| `node tests/queue.cjs` | @azure/storage-queue 12.32.0 | Queue lifecycle and pagination |
| `dotnet run --file tests/queue.cs` | Azure.Storage.Queues 12.28.2 | Queue lifecycle and pagination |
| `python3 -B tests/table_sdk.py` | azure-data-tables 12.7.0 | Table lifecycle, partition pagination and restart |
| `node tests/table.cjs` | @azure/data-tables 13.3.2 | Table lifecycle and conditional merge |
| `dotnet run --file tests/table.cs` | Azure.Data.Tables 12.13.0 | Table lifecycle, ETags and timestamp |

See [Table checks](docs/table.md#reproduce) and [Queue checks](docs/queue.md#reproduce) for installation and coverage.
Install the optional Python and JavaScript dependencies in their respective isolated environments.
The C# tests are file-based apps (tested with .NET SDK 11.0.101). The first run needs NuGet
access unless dependencies are cached. No Azure login or separate C# project is needed.
