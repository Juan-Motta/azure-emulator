# Cosmos DB for NoSQL · local HTTPS Gateway

The Cosmos HTTPS Gateway and optional visual explorer are [validated locally in v0.5](v0.5.md). Use synthetic data only: the local key is public, configuration is not encrypted at rest and the endpoint is for development.

## Start

From `backend/`, reuse a PEM certificate valid for IP address `127.0.0.1` or generate a one-day pair with Python and OpenSSL:

```sh
tls=$(mktemp -d)
helper="$PWD/tests/config"
(cd "$tls" && PYTHONPATH="$helper" python3 -B -c 'from probe import certificate; certificate()')
echo "Client CA: $tls/ca.pem"
cargo run --locked -- start --cosmos-port 8081 --tls-cert "$tls/server.pem" \
  --tls-key "$tls/server.key" --data-dir "$tls/state"
```

Use Gateway mode, trust only the temporary CA in the client and keep requests on the configured endpoint. The optional port accepts 0 for an assigned port. Blob remains enabled. Cosmos prints its URL after any other enabled HTTPS services and does not require the portal.

```text
AccountEndpoint=https://127.0.0.1:8081/;AccountKey=MDEyMzQ1Njc4OWFiY2RlZjAxMjM0NTY3ODlhYmNkZWY=;
```

In a second shell with the Python SDK installed, set `REQUESTS_CA_BUNDLE` to the printed path. From `backend/`:

```sh
PYTHONPATH=tests/cosmos python3 -B - <<'PY'
from azure.cosmos import PartitionKey
from client import connect

with connect("https://127.0.0.1:8081/") as client:
    db = client.create_database_if_not_exists("Store")
    orders = db.create_container_if_not_exists("Orders", partition_key=PartitionKey(path="/tenant"))
    orders.upsert_item({"id": "order-1", "tenant": "north", "total": 42})
    print(orders.read_item("order-1", partition_key="north")["total"])
    rows = orders.query_items(
        query="SELECT c.id, c.total FROM c WHERE c.total >= @min",
        parameters=[{"name": "@min", "value": 40}],
        partition_key="north", max_item_count=10)
    print(list(rows))
PY
```

Stop with Ctrl+C. Reuse the data directory to keep resources; the sample stores them inside the temporary directory. Remove the temporary files only when you no longer need that state.

## Start with test data

Use [Cosmos DB fixtures](testing.md#cosmos-db-fixtures) to start an ephemeral Gateway with databases, containers and documents already loaded. The [sample](../examples/cosmos-fixtures.json) uses the same `Store/Orders` names as above. With a connected client, no create or upsert is necessary:

```python
orders = client.get_database_client("Store").get_container_client("Orders")
assert orders.read_item("order-1", partition_key="west")["total"] == 42
assert orders.read_item("order-1", partition_key="east")["total"] == 18
```

## Phase 5 · visual explorer

Add `--portal` to the [start command](#start) alongside `--cosmos-port`. Open the printed portal URL and choose **Cosmos DB**. The [walkthrough](../../frontend/README.md#try-cosmos-db-for-nosql) covers provisioning, JSON edits and SQL. The portal and SDKs use the same data. If an SDK changes a document while it is open, the editor rejects a stale save rather than overwriting the newer version.

### Phase 5 validation — closed locally

The Chromium test exercises partitioned CRUD, stale edits, paging, read-only SQL results and switching back to Storage. It also inserts `9007199254740993` through the portal API and checks that a filter greater than `9007199254740992` returns that exact integer in the result panel. [Run the browser regression](../../frontend/README.md#development) with `COSMOS_TLS` set. The editor keeps large documents compact and removes formatting whitespace before sending them. This does not raise the Gateway request limit.

## Phase 4 · basic SQL queries

The local evaluator compares stored JSON integers exactly, including integer parameters. Fractional or exponent notation uses binary64. Comparing an integer with a floating-point value does not round the integer into an equal match. This is a local guarantee, not a promise of arbitrary precision in Azure. For interoperability, [Microsoft recommends strings for numbers beyond binary64 precision](https://learn.microsoft.com/en-us/azure/cosmos-db/nosql/modeling-data#numbers-in-json).

Use the existing SDK client and credentials. The example above returns the order in the `north` partition. Omit `partition_key` and set `enable_cross_partition_query=True` in Python to search across partitions.

| Example | Result |
| --- | --- |
| `SELECT * FROM c` | Complete documents, including system properties |
| `SELECT c.id, c.address.city FROM c WHERE c.active = true` | Objects with the available `id` and `city` fields |
| `SELECT TOP @n VALUE c.total FROM c WHERE c.total >= 10 AND c.tenant = @tenant` | Up to `@n` values across all pages, not per page |

Use a single source variable, simple dotted paths, and scalar literals or named parameters. Keywords are case insensitive; names and string values are case sensitive. Comparisons support `=`, `!=`, `<>`, `<`, `<=`, `>` and `>=`. Missing properties and comparisons between different types do not match. `SELECT VALUE` omits a missing field but preserves explicit null. Quoted values support [Cosmos string escapes](https://learn.microsoft.com/en-us/cosmos-db/query/constants) with either delimiter. For example, SQL literals `'Jos\u00e9'` and `"José"` match the same value. Prefer parameters for user input. Unsupported syntax returns 400; no ORDER BY, OR, joins, aggregates, functions or subqueries. Do not depend on result order.

For [REST queries](https://learn.microsoft.com/en-us/rest/api/cosmos-db/query-documents), POST a JSON object with `query` and optional `parameters` to `/dbs/{db}/colls/{container}/docs`. Sign the parent as for create. Send `Content-Type: application/query+json` and `x-ms-documentdb-isquery: true`. Specify the partition key, filter by equality on its path, or set `x-ms-documentdb-query-enablecrosspartition: true`. A successful response includes `Documents`, `_count` and `_rid`.

- Local bounds: 64 KiB request, 32 projected fields and 32 conditions. A page contains at most 100 matches. The 4 MiB local limit applies to the serialized JSON response, including field names, separators and metadata. If one projected result alone exceeds the limit, the emulator returns 413; request fewer fields. Use `x-ms-max-item-count` to reduce the page size.
- To release the shared SQLite connection between scans, each page examines at most 128 documents or stops after the document that brings the scanned JSON to 4 MiB, whichever comes first. This budget includes non-matches and is separate from the serialized response limit. Only returned results count toward `TOP`.
- **An empty page can have more results.** Follow `x-ms-continuation` until it is absent, even when `Documents` is empty. Replay it with the same container, query, parameters and partition scope. Pages do not share a snapshot. Changing the scope or recreating the container invalidates the cursor.
- The [Python](../tests/cosmos/resources.py), [JavaScript](../tests/cosmos/client.cjs) and [.NET](../tests/cosmos/client.cs) scenarios below exercise paged and cross-partition queries against the same data.

### Phase 4 validation — closed locally

- Both quote styles, Unicode escapes, invalid literals, overlapping projections, continuation and partition selection have Rust regressions. Python, JavaScript and .NET passed against the release Gateway. A query started on `057b4f6` resumed on the same SQLite file after the update and respected the remaining TOP count.
- Two 1.2 MB strings projected both directly and via their parent produced two 2,400,080-byte responses instead of one 4,800,112-byte response. Selecting only IDs from large items avoids spending the response budget on omitted properties.
- Local HTTPS comparison (15 requests per case, four matches and 20 unrelated arrays of 20,000 numbers): the median for partition equality with cross-partition enabled went from 7.37 ms to 1.57 ms. Explicit routing measured 1.58 ms on the updated binary. These are fixture measurements, not a latency guarantee.

## Resource contract

| Resource | Feed (GET list, POST create) | Item (GET read, DELETE remove) |
| --- | --- | --- |
| Database | `/dbs` | `/dbs/{database}` |
| Container | `/dbs/{database}/colls` | `/dbs/{database}/colls/{container}` |

- Use case-sensitive names. Containers require one Hash partition key path, for example `{"id":"Orders","partitionKey":{"paths":["/tenant"],"kind":"Hash"}}`. The local metadata request limit is 64 KiB.
- Sign the parent link for feeds and the full name link for individual reads and deletes. See [Cosmos authorization](https://learn.microsoft.com/en-us/rest/api/cosmos-db/access-control-on-cosmosdb-resources). A wrong signature returns 401.
- Create returns 201, duplicate 409, missing resource or parent 404, read 200 and delete 204. A stale `If-Match` fails with 412; a matching `If-None-Match` on a point read returns 304. Deleting a database also deletes its containers.
- Return `x-ms-continuation` unchanged to the same feed. Tokens from another database, a deleted and recreated database, or the previous local format return 400. Restart listing without a token in those cases. `x-ms-max-item-count` can reduce the 100-item local page size. Ordering is by name, not a snapshot across requests.
- This subset supports name-based addressing, not operations by RID or `_self`. It models IDs, partition definitions, timestamps and ETags, not throughput, indexing policies, TTL, offers or regional replication. Do not rely on extra provisioning options. Container replacement is not implemented.

## Phase 3 · partitioned documents

Within a container, a document is identified by **partition key and string ID together**. The same ID can exist in two partitions. Use the SDK's partition key argument for reads and deletes. On writes, include the value in the document at the configured path (for example `/tenant` or `/org/key`).

| Operation under `/dbs/{db}/colls/{container}/docs` | Success |
| --- | --- |
| POST a JSON document | 201; duplicate in the same partition returns 409 |
| POST with `x-ms-documentdb-is-upsert: true` | 201 for insert, 200 for replacement |
| GET `/{id}` | 200, or 304 for a matching `If-None-Match` |
| PUT `/{id}` | 200; replaces the entire document, preserving its RID |
| DELETE `/{id}` | 204 |

- Send `x-ms-documentdb-partitionkey` as a single-element JSON array, e.g. `["north"]`. Missing headers and mismatched replacement IDs return 400. A valid header that disagrees with the document key returns [400 with substatus 1001](https://learn.microsoft.com/en-us/azure/cosmos-db/troubleshoot-bad-request#wrong-partition-key-value). A point lookup in another partition returns 404 unless that partition has its own item with that ID.
- Use `If-Match` with the current ETag on replace or delete. A stale value returns 412. Updates generate a new ETag. To move a document, create it in the destination and delete the original.
- String keys use the [partition key byte limits](https://learn.microsoft.com/en-us/azure/cosmos-db/concepts-limits) on the decoded UTF-8 value: 101 bytes for explicit Hash v1 and 2,048 for v2. Locally, omitted versions use the v2 limit. Oversized writes return 400. For cleanup, an existing oversized item can still be read or deleted using its original key. To retain it, copy it to a supported key before deleting the original.
- Local limits: 2 MiB JSON request, ID up to 1,023 UTF-8 bytes without control characters, `/`, `\`, `?` or `#`. One Hash path with simple property segments. Strings, booleans, null, undefined (missing field, header `[{}]`) and JSON numbers are distinct. Numbers use double precision with magnitude limited to 9,007,199,254,740,991; use strings for larger keys.
- The Gateway exposes one logical routing range for .NET discovery. No physical splitting, PATCH, GET item feeds, TTL or change feed. Existing phase 2 databases need no reprovisioning. Container creation and document writes reject partition paths rooted at generated fields (`_etag`, `_rid`, `_ts`, `_self`, `_attachments`) with 400. For such a legacy container, create a new one using an application property.

### Phase 3 validation — closed locally

- Rust tests exercise both byte boundaries with escaped Unicode, partition mismatches on create and replace, conditional reads and legacy cleanup. The release Gateway passed the three SDK scenarios below. A round trip from `87f6781` to the new binary and back used the same SQLite file, with no migration.
- Local comparison against `87f6781`: 30 signed HTTPS DELETE requests per case with a stale ETag (412), one connection per request, release builds. Mean latency for a 950,000-zero array fell from 15.89 to 7.94 ms. A 1.9 MB string stayed near 2.5 ms and a small item near 1.6 ms. These are local observations, not throughput guarantees.

## Phase 2 validation — closed locally

- Conditional reads and deletes compare quoted ETags as complete values. Only a standalone `*` is a wildcard. `If-Match` requires strong comparison; `If-None-Match` also accepts weak tags. Malformed lists return 400.
- Database listings and each database's container listing use separate cursors. Container cursors include the database RID, not its reusable name. These are local paging markers, not authorization credentials.
- The Rust regressions cover conditional deletion and cursor isolation. The release Gateway passed Python, JavaScript and .NET checks, including a Python race with 16 creates (one success and 15 conflicts), restart and cross-client reads.

## Reproduce both SDK checks

For a single language, use the [compatibility runner](compatibility.md#cosmos-db-for-nosql-phase-4) with `--service cosmos --language python`, `javascript` or `dotnet`. The two checks below additionally exercise the standalone Gateway probe and shared data across clients.

From `backend/`, use an environment without cloud or registry credentials. The SDKs are test-only. The initial installs and NuGet restore require public package access. Use OpenSSL, Python 3.14, Node.js 26 and the .NET 11 SDK for the tested setup.

```sh
cargo test --locked --all-targets
cargo build --locked --release
azemu="$PWD/target/release/azemu"
cargo build --locked --example cosmos_probe
binary="$PWD/target/debug/examples/cosmos_probe"
work=$(mktemp -d)
cp tests/config/probe.py tests/cosmos/*.py tests/cosmos/client.cjs tests/cosmos/client.cs "$work/"
cd "$work"
(
  export HOME="$work/home" DOTNET_CLI_HOME="$work/home" NUGET_PACKAGES="$work/packages"
  export DOTNET_GENERATE_ASPNET_CERTIFICATE=false DOTNET_CLI_TELEMETRY_OPTOUT=1
  mkdir -p "$HOME"
  python3 -m venv venv
  venv/bin/python -m pip install azure-cosmos==4.17.2
  npm install --no-save --ignore-scripts --no-audit --no-fund @azure/cosmos@4.10.4
  venv/bin/python -B probe.py "$binary"
  venv/bin/python -B resources.py "$azemu"
)
```

The [shared runner](../tests/config/probe.py) creates a disposable CA and server certificate, checks rejection without trust, runs the three clients and stops the server. No system trust changes are needed. Discard the temporary directory afterward. The .NET CLI may also keep a file-based build in its runfile cache.

The [resource runner](../tests/cosmos/resources.py) starts a disposable server, creates two databases with identically named containers, restarts, checks paging and passes the same state to Node.js and .NET. All three SDKs exercise document CRUD. Python checks duplicate IDs across partitions, persistence, stale deletes and eight conditional replacements with one winner. JavaScript and .NET read the surviving Python item and exercise their own documents. Recreating the database and container must not restore deleted items.

## Phase 1 account fixture

| Client | Account read | Transport |
| --- | --- | --- |
| [Python](../tests/cosmos/client.py) · azure-cosmos 4.17.2 | `get_database_account()` | Gateway, explicit CA via Azure Core transport |
| [JavaScript](../tests/cosmos/client.cjs) · @azure/cosmos 4.10.4 | `getDatabaseAccount()` | HTTPS with `NODE_EXTRA_CA_CERTS` |
| [.NET](../tests/cosmos/client.cs) · Microsoft.Azure.Cosmos 3.65.0 | `ReadAccountAsync()` | Gateway with a custom root trust store; Newtonsoft.Json 13.0.3 |

All clients read one local read/write region and reject an incorrect account key with 401. Each uses only the configured endpoint; this verifies the returned account metadata, not regional routing or failover. Python normally skips TLS verification on IPv4 loopback in this version. The transport overrides that behavior. A separate check with an unrelated CA failed certificate validation for each SDK.

The [Rust example](../examples/cosmos_probe.rs) reuses the existing TLS listener. It validates the host, date (15-minute tolerance) and [master-key signature](https://learn.microsoft.com/en-us/rest/api/cosmos-db/access-control-on-cosmosdb-resources). The account read signs empty resource type and resource link. The fixed key is public test data, never an Azure credential. The fixture does not log credentials or request headers.

## Phase 1 validation — closed locally

- [Request headers](https://learn.microsoft.com/en-us/rest/api/cosmos-db/common-cosmosdb-rest-request-headers): send exactly one nonblank `x-ms-version`. Missing, blank, repeated or comma-separated versions return 400. The fixture does not negotiate API releases.
- [Response headers](https://learn.microsoft.com/en-us/rest/api/cosmos-db/common-cosmosdb-rest-response-headers): a single nonblank `x-ms-activity-id` is echoed on success and errors. Otherwise the fixture generates a UUID.
- The Rust regressions cover version validation, activity IDs and rejection of missing authorization, malformed dates and signed dates outside the allowed window. The three SDK checks above passed again against the release fixture. These are account reads only.

The standalone example still serves only account discovery. Session consistency is advertised metadata only. No Direct Mode or session tracking.
