# Deploy local Storage from ARM JSON or Bicep

**[v0.3 validation](v0.3.md):** both formats use the same local Storage plan. The examples require no Azure login or running server.

## Preview and start

From `backend/`, run `cargo build --locked`, then:

```sh
target/debug/azemu deploy examples/template.json --preview --parameters examples/local.parameters.json --data-dir ./data
target/debug/azemu start --template examples/template.json --parameters examples/local.parameters.json --data-dir ./data --portal
```

Use `examples/main.bicep` instead for either command if the Bicep CLI is installed.

On a fresh directory the preview prints:

```text
would create Container documents
would create Queue jobs
would create Table Customers
3 to create, 0 existing
```

Preview validates the whole template and checks names in dependency order. It does not create the directory, initialize schemas, run migrations or write resources. It reads one snapshot, not a reservation: changes by other processes can affect a later deployment. It does not test write permissions or predict write failures.

Start validates the template, binds the requested ports, then applies the plan once before printing endpoint URLs and serving requests. Errors stop startup. The template does not enable extra listeners: use `--portal` for all services or set `--queue-port` and `--table-port` individually. Startup stdout defaults to one URL per line. Use [`--output json`](testing.md) for named endpoints or replace `--data-dir` with `--ephemeral` for a fresh deployment. On `start`, `--parameters` requires `--template`.

Run the preview again in a second terminal against the same directory to see `0 to create, 3 existing`.

For disposable test data, combine `start --ephemeral --template` with [`--fixtures`](testing.md#storage-fixtures). Unlike a template alone, a fixture that names queues or tables also enables their listeners.

## Bicep

Install the official Bicep CLI on `PATH` or use the binary installed by Azure CLI under `~/.azure/bin`. From `backend/`:

```sh
cargo build --locked
target/debug/azemu deploy examples/main.bicep --parameters examples/local.parameters.json --data-dir ./data
```

The [Bicep example](../examples/main.bicep) uses parent references and a parameter with `@description`. The description is informational; it does not change defaults or overrides. It creates the same three resources as the JSON example below. Run both against the same directory to see three existing resources on the second run.

For `.bicep` only (including preview and startup), azemu runs `bicep build <absolute-path> --stdout --no-restore`. Diagnostics go to stderr. No intermediate JSON file is written. Use trusted local templates: the compiler can read local files and configuration. Disabling module restore is not a sandbox. Use ARM JSON parameters, not `.bicepparam`. Only compiled output matching the subset below works; module deployments are not supported.

Run `python3 -B tests/bicep.py -v` after building. Tested with Bicep CLI 0.49.2. Compiler-dependent tests skip if the CLI is absent.

Flat resource names can be targets of explicit `dependsOn` references. A service marked `existing` can supply a parent name when the compiler resolves it from local strings. This does not query Azure or check that the service exists.

## ARM JSON

From `backend/`, deploy a template into the same data directory you use with `start`. No running server, Azure login, network access or external compiler is needed for JSON. This is the first local control-plane subset, not a general ARM interpreter.

```sh
cargo build --locked
target/debug/azemu deploy examples/template.json --parameters examples/local.parameters.json --data-dir ./data
target/debug/azemu start --data-dir ./data --portal
```

Open the printed portal URL. You should see the **documents** container, **jobs** queue and **Customers** table. Run the same deployment again from another terminal:

```text
existing Container documents
existing Queue jobs
existing Table Customers
0 created, 3 existing
```

Without [the override file](../examples/local.parameters.json), [the template](../examples/template.json) creates **orders** instead of **jobs**. An existing jobs queue remains. Refresh the portal after a deployment. Both commands default to `.azemu` relative to the current working directory.

## Supported input

`azemu deploy <TEMPLATE> [--preview] [--parameters <PARAMETERS>] [--data-dir <DATA_DIR>]`

Use an ARM resource-group template with a `resources` array. Nested declarations use relative types and names. Flat declarations use full types and names. The account and its three default services are logical parents, not created resources. They may be omitted for fully qualified children.

```json
{
  "resources": [
    {
      "type": "Microsoft.Storage/storageAccounts/queueServices/queues",
      "apiVersion": "2023-05-01",
      "name": "devstoreaccount1/default/jobs"
    }
  ]
}
```

| Type relative to `Microsoft.Storage/storageAccounts` | Local meaning |
| --- | --- |
| Account itself | Only `devstoreaccount1`. Optional `StorageV2` kind, `Standard_LRS` SKU and location are descriptive only. |
| `blobServices`, `queueServices`, `tableServices` | Only `default`. A declaration does not start a listener. |
| `blobServices/containers` | Private container. The only supported nonempty properties object is `{"publicAccess":"None"}`. |
| `queueServices/queues` | Empty queue on first creation. |
| `tableServices/tables` | Empty table on first creation. Table identity is case-insensitive. |

- Use the exact type spelling shown and API version `2023-05-01`. Omit properties or use `{}` unless noted above. The service name validators also apply to deployments.
- The two example files show the supported 2019-04-01 schema URLs. Schema and content version may be omitted for local shorthand. No schema is downloaded.
- Declare string parameters, optionally with a literal `defaultValue`. Supply overrides as `{"parameters":{"queueName":{"value":"jobs"}}}`. Resource names and account location can contain a whole-value reference such as `[parameters('queueName')]`. Parameter names are case-sensitive. Optional parameter metadata must be an object containing only a string `description`. Missing required values, unknown overrides and non-string values fail validation.
- String variables, names and account locations accept `parameters()`, `variables()`, `concat()` and `format()` with numeric placeholders. Use `split(text, separator)[n]` to select one segment with a nonempty string separator and a zero-based integer literal, for example `split('devstoreaccount1/default', '/')[1]`. Missing or out-of-range indexes fail validation. Expressions are bounded (4 KiB, 16 levels, 128 values). Compiler provenance under `metadata._generator` does not affect deployment.
- Each `dependsOn` entry must be a `[resourceId(...)]` expression naming a declared resource, with one argument per name segment. Nested children also depend on their parent. Missing targets and cycles fail before storage opens. Ready resources follow declaration order.
- Other functions, outputs, conditions, loops, linked deployments, tags and additional providers are unsupported.

## Failure and persistence

Use JSON objects for the template, each resource, parameter definitions and overrides. Only `resources` and `dependsOn` take arrays; positional arrays cannot replace objects. Keys must be unique within each object, including after decoding JSON escapes. Omit optional fields instead of setting them to `null`. Invalid plans fail before the data directory is opened.

Schema initialization reserves the SQLite writer before checking for legacy Blob migrations. A short-lived writer can finish first; prolonged contention can still time out. Initialization is separate from provisioning: a write failure may leave a database and schema, but all resource inserts share one transaction. No success report is printed before commit. Errors go to stderr with a nonzero exit status.

This is **additive**: no resource deletion, data seeding or property reconciliation. Deployment does not replace existing containers, queues or tables. A resource absent from the template is never removed. No deployment history or separate state file is maintained.

Run `python3 -B tests/deployment.py -v` after building. The tests exercise parameter overrides, repeated deployment with signed Storage clients, preflight rejection and a forced write failure across all three services.

## Closure evidence

The measurements below cover the initial ARM implementation. See [v0.3 results](v0.3.md) for the integrated preview, startup and cross-format checks.

Run the deployment checks against the optimized binary from `backend/`:

```sh
cargo build --release --locked
AZEMU_BIN=target/release/azemu python3 -B tests/deployment.py -v
```

The eight tests include invalid object shapes, duplicate keys (including escaped keys), nulls, rollback, data preservation and a legacy migration held behind a writer for 250 ms. The release also passed 64 HTTP checks and the Chromium lifecycles. The nine pinned SDK scenarios passed against the debug build.

A separate stress run used 12 isolated databases per starting state and four concurrent deployments per database. All 48 fresh, 48 current and 48 legacy attempts succeeded. The previous review observed seven failures on legacy databases. Integrity and foreign-key checks passed; legacy Blob bytes and ETags, queue text, receipt and delivery count were preserved. This is not a guarantee under indefinite contention.

Local release timings in milliseconds, including CLI startup and captured output. Flat resources alternated between containers, queues and tables. Each size used a fresh directory, then five redeployments of the same file.

| Resources | First deployment | Median redeployment | Previous median (7a86a36) |
| ---: | ---: | ---: | ---: |
| 3 | 8.6 | 5.7 | 5.9 |
| 300 | 10.2 | 8.4 | 8.1 |
| 800 | 14.9 | 13.4 | 12.8 |
| 3,000 | 35.1 | 31.2 | 30.4 |

These are local observations, not performance thresholds. Idempotence applies to resources and their data, not byte-for-byte equality of SQLite files or internal sequence counters.
