# Testing tools · v0.8

[Closed locally: verification, measurements and reproduction](v0.8.md).

Run independent instances without choosing ports or touching your normal data. From `backend/`:

```sh
cargo build --locked
target/debug/azemu start --ephemeral --portal --output json
```

Example stdout (one line; ports vary):

```json
{"blob":"http://127.0.0.1:51420/devstoreaccount1","portal":"http://127.0.0.1:51423","queue":"http://127.0.0.1:51421/devstoreaccount1","table":"http://127.0.0.1:51422/devstoreaccount1"}
```

Open the `portal` URL or pass the Storage URLs, including the account path, to your SDK. Stop with Ctrl+C.

## Run a test command

From `backend/`, use the same startup options and put `--run` last:

```sh
target/debug/azemu start --ephemeral --fixtures examples/fixtures.json \
  --run python3 -c 'import json, os; print(json.loads(os.environ["AZEMU_ENDPOINTS"])["blob"])'
```

Replace the Python example with your test command, e.g. `--run npm test` or `--run dotnet test` in your project. Read `AZEMU_ENDPOINTS` as JSON in the test process. It contains exactly the enabled URLs from [endpoint discovery](#choose-the-lifecycle-and-output-independently), including any HTTPS and Service Bus listeners. It does not configure SDK credentials or certificate trust.

- The command starts only after template deployment, fixture loading and listener setup succeed. The child inherits the working directory, stdout, stderr and environment with `AZEMU_ENDPOINTS` set. Terminal stdin is replaced with EOF to prevent interactive prompts from suspending the test. Redirected files and pipes are passed through. There is no separate discovery line. Explicit `--output` conflicts with `--run`.
- Every argument after `--run` belongs to the command. Azemu does not insert a shell. Only run trusted commands; ephemeral storage does not sandbox the test process.
- Azemu stops serving and removes temporary data before returning the command's exit code (0–255). Launch failure, interruption, termination by signal or an unrepresentable code returns 1. CLI usage errors return 2. Use the test framework's timeout for hung tests.
- On Unix, azemu stops remaining workers in the command's process group on both exit and cancellation. Workers that leave the group are not managed. On other platforms, only the direct child is managed. Wait for any required background work before returning from the command.

**Phase 6 closed locally.** The startup suite checks successful and nonzero exits with workers holding output pipes open, terminal EOF, redirected input, cancellation and concurrent Storage retries. From `backend/`, run `python3 tests/ephemeral.py` after `cargo build --locked`.

## Deterministic Storage failures

```sh
target/debug/azemu start --ephemeral --fixtures examples/fixtures.json --fail-blob 2 --output json
```

Send three signed reads for `documents/hello.txt`. The first two HTTP attempts return **503 ServerBusy**; the third reads `Hello World`. An SDK with automatic retries may succeed in a single call. Use `--run` instead of `--output json` to exercise the same behavior in a test command.

- `--fail-blob N`, `--fail-queue N` and `--fail-table N` require `--ephemeral` and a positive integer. Queue and Table are enabled automatically on free ports unless explicitly configured.
- Each listener counts its first N authenticated HTTP attempts across all clients, methods and resources, before operation validation or writes. Counters reset at startup. With concurrent requests the count is fixed, not which client fails.
- Invalid signatures, fixture loading and in-process portal operations do not consume failures. Blob and Queue use XML, Table uses OData JSON. Other services are not affected.

## Choose the lifecycle and output independently

- `start` still uses persistent `.azemu` data, Blob on port 10000 and one line per URL. `--portal` also enables Queue, Table and the portal on 10001, 10002 and 8080.
- `--ephemeral` uses a new temporary directory for all enabled services. It conflicts with explicit `--data-dir`. Only enabled listeners get ports. An explicit port wins; use 0 to let the OS choose. For example, `--ephemeral --queue-port 0` starts Blob and Queue without the portal.
- `--output json` emits a single object after successful initialization, also in persistent mode. Read **one line**, not EOF: the process stays alive. Errors go to stderr. Only enabled endpoints appear. The object contains no keys, credentials or filesystem paths.
- `--output text` is the default. Text order follows the table below, skipping disabled listeners. Do not rely on JSON property order.

| JSON keys | Enable with |
| --- | --- |
| `blob`, `queue`, `table`, `portal` | Blob always; `--queue-port`, `--table-port` or `--portal` |
| `serviceBus`, `serviceBusAdmin` | `--service-bus-port`, then optionally `--service-bus-admin-port` |
| `appConfig`, `vault`, `cosmos`, `identity` | `--app-config-port`, `--vault-port`, `--cosmos-port`, `--identity-port` respectively |

HTTPS listeners still require `--tls-cert` and `--tls-key`. Temporary state does not inherit existing applications. For tests that register applications with a separate CLI process or verify recovery after a restart, use a test-owned `--data-dir` and dynamic ports instead.

## Storage fixtures

From `backend/`, start with the [example](../examples/fixtures.json). No template, portal or network account is required.

```sh
target/debug/azemu start --ephemeral --fixtures examples/fixtures.json --output json
```

The returned endpoints are ready to use: read `documents/hello.txt`, peek at `orders`, or query `Customers` for partition `customers` and row `001`. Add `--portal` to explore them visually.

```json
{
  "version": 1,
  "blob": {
    "documents": {
      "hello.txt": { "content": "Hello World" }
    }
  },
  "queue": {
    "orders": ["order-001", "order-002"]
  },
  "table": {
    "Customers": [
      { "PartitionKey": "customers", "RowKey": "001", "name": "John" }
    ]
  }
}
```

Use a UTF-8 JSON object of at most 16 MiB. The numeric `version` must be 1. Each service section is optional. Omit a section instead of setting it to null. Unknown fields and duplicate resource keys are rejected.

Limits are per file, not per section. A counting pass rejects oversized collections before building the in-memory fixture:

- 1,000 resources: Storage containers, queues, tables, Cosmos databases and containers, and declared Service Bus queues, topics and subscriptions, including empty ones.
- 10,000 records total (blobs, messages, entities, settings, secrets, Cosmos documents and Service Bus deliveries combined).
- 100,000 fields total (one `content` per blob plus all entity fields, including keys and type annotations, plus setting and secret fields including individual tags and attributes, and every Cosmos document property and array element at any depth). Table property values must be scalar or null.

For larger scenarios, use the SDKs after startup instead of enlarging the seed.

| Section | Shape and behavior |
| --- | --- |
| `blob` | Container → literal blob name → object with string `content`. Do not URL-encode names. The stored bytes are UTF-8, not Base64-decoded. Normal block blob limits apply (8 MiB). |
| `queue` | Queue → array of text messages in insertion order. Repeated messages are allowed. Each must fit 64 KiB of UTF-8 and be representable in XML. The normal visibility and seven-day lifetime defaults apply. |
| `table` | Table → array of entities with string `PartitionKey` and `RowKey`. Use the [same property types](table.md) as an insert. Duplicate entity keys fail the load. Table names are case-insensitive. |

Each named container, queue or table is provisioned even if empty. A named queue or table enables its listener automatically on a free port unless you set the corresponding port. Infrastructure and data can also be supplied together:

```sh
target/debug/azemu start --ephemeral --template examples/template.json \
  --fixtures examples/fixtures.json --portal
```

Replace the template with `examples/main.bicep` if the official compiler is installed. Resources declared by both inputs are shared. Template-only resources follow the existing listener rules.

**Isolation:** `--fixtures` requires `--ephemeral`. The CLI checks the file structure and resource names first. It then inserts data through Storage operations in the private environment. A rejected item stops startup, prints a diagnostic on stderr and discards the environment without announcing endpoints. Queue messages, Table entities, App Configuration, Key Vault and Cosmos data share one transaction. Storage resource creation, Blob writes and the Service Bus transaction commit separately; isolation comes from discarding the entire temporary directory. Run the same command again for fresh data; generated timestamps, IDs and ETags can change. Use synthetic data only.

**Diagnostics for all fixtures:** A rejected fixture exits with status 1 and no discovery output. Errors identify the file and report a line and column for JSON or schema failures, or a validation reason with an item index when available. The loader does not print input values or resource names. This keeps stderr small even when a test runner waits for discovery before reading errors.

**Phase 2 measurements** (local macOS release build, not CI thresholds). From process launch to JSON discovery, 10,000 one-byte messages took 135–147 ms and 10,000 two-key entities took 103–118 ms over three runs each, versus 7.45–8.02 s and 4.46–4.58 s before batching. Peak process RSS rose from 17 to about 20 MiB for the entities because documents are prepared before insertion. Rejecting a single 15 MiB message of ampersands peaked at 36 MiB instead of 115 MiB. Two blobs just below 8 MiB each still peaked at about 59 MiB; the file limit is not a process memory limit.

## App Configuration and Key Vault fixtures

Use [config-fixtures.json](../examples/config-fixtures.json) with the [temporary TLS certificate](app-configuration.md#start). From `backend/`, after creating the certificate in `$tls`:

```sh
cargo run --locked -- start --ephemeral --output json \
  --fixtures examples/config-fixtures.json \
  --app-config-port 0 --vault-port 0 \
  --tls-cert "$tls/server.pem" --tls-key "$tls/server.key"
```

Trust `$tls/ca.pem` in the test client. Use the returned `appConfig` and `vault` URLs, not fixed ports. The example sets `Shop:Mode` to `demo` without a label and `offline` with label `test`. Read `Shop:Password` to obtain a Key Vault reference, then read the secret with a Vault client.

Both arrays are optional and can coexist with Storage sections in the same version 1 file. A nonempty array requires its own HTTPS port flag (0 for automatic allocation) and the shared TLS pair. Omit the unused service and its port when testing only one. Existing client authentication still applies.

- `appConfig`: each entry requires a string `key` and either `value` (string or null) or `secret` (name of a secret in this file). Optional `label`, `tags` and, for literal values, `content_type`. Duplicate key/label pairs fail; omitted, null and empty labels identify the same setting. The usual 10 KiB setting limit applies.
- `vault`: each entry requires a unique case-insensitive `name` and a string `value` up to 25 KiB. Optional `contentType`, `tags` and `attributes` (`enabled`, `exp`, `nbf`) follow the secret write contract. Each startup creates one fresh version per secret. Use the client to rotate it.
- `secret` generates a [versionless local reference](app-configuration.md) using the bound Vault port. Only the URI is stored in App Configuration, not the secret value. No remote lookup or substitution takes place. Array order between sections does not matter.

Use synthetic values only: the source file is plain JSON and is not removed on shutdown. Failed imports do not publish endpoints. Diagnostics use zero-based item indexes for service validation errors.

**Phase 3 closed locally.** Verified HTTPS reads, rotation without changing the reference ETag, disabled secrets, isolation and cleanup. In a local release build, 5,000 secrets and 5,000 references reached discovery in 128–132 ms with 18.5 MiB peak RSS. These figures are observations, not CI thresholds.

## Cosmos DB fixtures

From `backend/`, generate the temporary certificate as shown in [Cosmos DB setup](cosmos.md#start), then run the [example](../examples/cosmos-fixtures.json):

```sh
cargo run --locked -- start --ephemeral --output json \
  --fixtures examples/cosmos-fixtures.json --cosmos-port 0 \
  --tls-cert "$tls/server.pem" --tls-key "$tls/server.key"
```

Use the returned `cosmos` URL in Gateway mode and trust `$tls/ca.pem`. Add `--portal` to inspect the data visually. No portal or provisioning request is required to use the SDK. The example creates `Store/Orders`. Reading `order-1` with partition key `west` returns total 42; the same ID in `east` returns 18.

- Add `cosmos` to any version 1 fixture: database name → container name → object with required `partitionKey` and optional `documents` array. Use `{}` for an empty database. Nonempty `cosmos` requires the explicit Cosmos port and TLS pair.
- Use a single Hash v2 path such as `/tenant` or `/user/region`. The service extracts the partition from each document. Missing, null, Boolean, number and string keys are distinct; objects and arrays cannot be partition keys. String keys are limited to 2,048 UTF-8 bytes.
- Supply a valid string `id` per document. Duplicate IDs in the same logical partition fail startup rather than replacing data. Nested objects and arrays are supported; duplicate JSON fields are rejected. The compact document input is limited to 2 MiB, and the generated container definition to 64 KiB.
- The emulator generates resource IDs, timestamps and ETags at startup. Use the returned ETag for conditional writes. Restarting creates fresh state, not a backup restore.

**Phase 4 closed locally.** Verified typed partition isolation, nested JSON, duplicate rejection, ETags and paginated SQL with the portal and Python SDK. On a local release build, 10,000 flat documents reached discovery in 165–168 ms with 18 MiB peak RSS. The same count with nested objects and arrays took 184–188 ms and up to 33.5 MiB.

## Service Bus fixtures

From `backend/`, use the [Service Bus example](../examples/service-bus-fixtures.json):

```sh
cargo run --locked -- start --ephemeral --output json --fixtures examples/service-bus-fixtures.json
```

Use the returned `serviceBus` URL as the AMQP endpoint. The fixture enables a free port when it declares at least one queue or topic. An explicit `--service-bus-port` wins. No certificate, portal or administration listener is needed. Add `--portal` to peek at the messages. To enable management, pass both `--service-bus-port 0` and `--service-bus-admin-port 0`.

- `serviceBus.queues` maps queue names to arrays of UTF-8 strings. The example loads `order-1` and `order-2` into the broker's existing `orders` queue and creates an empty `returns` queue. Queue Storage's `queue` section is independent.
- `serviceBus.topics` maps topic names to objects with optional `subscriptions` (names) and `messages` (strings). Subscriptions are created before publication. In the example, `billing` and `audit` each receive a copy of `order-created` from `events`. Completing or dead-lettering one copy does not affect the other. A topic without subscribers retains no messages.
- Names follow the [broker rules](service-bus.md). Queue and topic names share a case-insensitive namespace; subscription names are unique within each topic. Each string is a separate message, even for repeated text. IDs and enqueue times are generated on each start. Use the SDK for custom properties, TTL, locks and dead letters.
- Maximum 64 KiB of UTF-8 per message. Each publication counts once per subscription (at least once) against the file-wide 10,000-record limit. Service Bus text including copies must fit 16 MiB, in addition to the 16 MiB JSON file limit.

Service Bus uses its own SQLite transaction. No endpoint is announced until all requested services are ready; failures discard the entire temporary environment. Only use synthetic data.

**Phase 5 closed locally.** The CLI regression suite covers queue ordering, subscription copies, shared limits, cleanup and startup with unread stderr. It includes a malformed topic whose `messages` is a 64 KiB string instead of an array.

## Start from Python on Unix

```python
import json
import subprocess

with subprocess.Popen(
    ["target/debug/azemu", "start", "--ephemeral", "--portal",
     "--template", "examples/template.json", "--output", "json"],
    stdout=subprocess.PIPE, text=True,
) as server:
    try:
        endpoints = json.loads(server.stdout.readline())
        print(endpoints["blob"])
    finally:
        server.terminate()
        server.wait(timeout=10)
```

[ARM JSON and Bicep](deployment.md) provision resources before discovery; a template does not enable extra services. Stop the child and wait before ending the test. Ctrl+C and Unix SIGTERM trigger cleanup in ephemeral mode. A forced kill, crash or power loss can leave an `azemu-*` directory under the OS temporary root. Only use synthetic data. The emulator never sweeps other runs' directories.

## Cancellation during startup

In ephemeral mode, signal handling starts before template compilation. On Unix, Ctrl+C or SIGTERM stops the compiler and its process group and waits for the compiler to exit. A process that deliberately leaves the group is not covered. On non-Unix systems the emulator targets the compiler directly, not a descendant tree.

The temporary data directory is created only after template preparation succeeds. If SQLite initialization is already running, shutdown waits for initialization to finish before cleanup. An interrupted start can therefore exit successfully without printing an endpoint. Treat EOF before the first line as a cancelled or failed start, not a ready server.

## Verify

Run `python3 -B tests/ephemeral.py` and `python3 -B tests/fixtures.py` after building. Requires OpenSSL for the full endpoint matrix. [Mixed-service recovery](../tests/integrated.py) uses named discovery with persistent test state.

The Unix regressions interrupt a simulated compiler with a child process while a second server stays available. They also interrupt startup once the identity database appears. Run `python3 -B tests/bicep.py` with the official compiler installed for the separate compilation and deployment checks.

On macOS, 30 release-mode cancellations with a simulated 120 ms compiler left no temporary state after the fix (21 of 30 left state on the baseline). Median time from SIGTERM to exit was 1.1 ms versus 131 ms. These measurements describe this local cancellation scenario, not general startup performance.
