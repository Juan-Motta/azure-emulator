# Event Grid Basic: local custom topics

Use one optional HTTPS listener to publish to multiple persistent topics. No Azure account, background delivery worker or additional database is required.

## Publish an event

Save this as `topics.json`. Use distinct, disposable local keys, never Azure credentials.

```json
[
  {"name":"orders","schema":"EventGrid","key":"orders-key"},
  {"name":"alerts","schema":"CloudEvent","key":"alerts-key"}
]
```

Use a server certificate valid for IP address `127.0.0.1` and its private key:

```sh
azemu start --event-grid-port 8445 --event-grid-topics topics.json \
  --tls-cert server.pem --tls-key server.key --data-dir .azemu
```

From another terminal, trust the issuing CA for this request:

```sh
curl --fail --include --cacert ca.pem \
  'https://127.0.0.1:8445/api/events?api-version=2018-01-01' \
  -H 'aeg-sas-key: orders-key' -H 'Content-Type: application/json' \
  --data '[{"id":"42","subject":"/orders/42","eventType":"Order.Created","eventTime":"2026-01-01T00:00:00Z","dataVersion":"1","data":{"total":12}}]'
```

Expect HTTP 200 after commit. For an SDK, pass the full endpoint ending in `/api/events` and the topic key. Use port `0` and `--output json` for discovery: append the path to `eventGrid`. The same base URL is available in `AZEMU_ENDPOINTS` with `--run`.

## Local contract

- Unlike Azure's per-topic hostnames, the shared listener selects the topic by its unique `aeg-sas-key`. The local path `/topics/orders/api/events` additionally checks that the key belongs to `orders`. Missing, wrong or conflicting credentials return 401.
- Send a nonempty array to `POST /api/events?api-version=2018-01-01`. Use `application/json` for [Event Grid](https://learn.microsoft.com/en-us/azure/event-grid/event-schema) and `application/cloudevents-batch+json` for [CloudEvents 1.0](https://learn.microsoft.com/en-us/azure/event-grid/cloud-event-schema). The optional `overload` must match the schema (`EventGridEvent` or `cloudEvent`). Invalid envelopes, media types or queries return 400; requests over 1 MiB return 413.
- Topic names are case-insensitive, 3–50 ASCII letters, digits or hyphens. Keys must be nonempty printable ASCII without spaces. The file is limited to 1 MiB. Only key hashes are stored; protect the plaintext JSON file.
- Restart with the same data directory and port option, without needing the topics file. Reapplying identical definitions is safe. Conflicting keys or schema changes reject the entire import. Omitting a topic never deletes it.
- Each batch is one SQLite insert in array order. Invalid batches write nothing. Repeated IDs are not deduplicated. Events accumulate until the local data is removed; use `--ephemeral` for disposable runs.

Inspect publications using a read-only SQLite client:

```sql
-- .azemu/blob.sqlite
SELECT sequence, topic, body FROM event_grid_events WHERE topic = 'orders' ORDER BY sequence;
```

This is a publishing subset, not ARM management. Omit the Event Grid envelope's `topic` property. The emulator stores the published JSON, not a delivery envelope. No subscriptions, forwarding, automatic retention, SAS tokens, Entra ID or portal integration yet.

## Reproduce

From `backend/`, with Python 3.11+ and OpenSSL:

```sh
cargo build --locked
python3 -B tests/event_grid/topics.py target/debug/azemu
```

To verify Python, Node.js and .NET publishers against the running binary, start in
`backend/` with no registry credentials. Use a disposable directory, .NET 10+
and network access for package installation and the first NuGet restore:

```sh
backend="$PWD"
work=$(mktemp -d)
cp tests/event_grid/client.* "$work/"
cd "$work"
export HOME="$work" NUGET_PACKAGES="$work/packages" DOTNET_GENERATE_ASPNET_CERTIFICATE=false
export DOTNET_CLI_TELEMETRY_OPTOUT=1 PIP_CONFIG_FILE=/dev/null
python3 -m venv venv
venv/bin/python -m pip install azure-eventgrid==4.22.1
npm install --no-save --ignore-scripts --no-audit --no-fund @azure/eventgrid@5.12.0
venv/bin/python -B "$backend/tests/event_grid/topics.py" "$backend/target/debug/azemu" --sdk
```

The runtime check reads back the SDK payloads from SQLite for both schemas. It also checks restart, idempotent setup, conflicting definitions, topic isolation, concurrent batches and rejected requests.
