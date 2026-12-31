# Event Grid Basic: local custom topics

Use one optional HTTPS listener to publish to multiple persistent topics. Add optional local webhooks to receive events in the same process. No Azure account or separate database is required.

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
- Each envelope must have unique JSON property names, including after decoding escapes. This check does not rewrite nested `data` or round large numbers. A repeated attribute in any event rejects the entire batch with 400.
- For [CloudEvents](https://github.com/cloudevents/spec/blob/v1.0.2/cloudevents/spec.md), `source` must be a nonempty URI reference (relative references are allowed). Optional `dataschema` must be a URI with a scheme, `datacontenttype` a media type, `subject` a nonempty string and `time` an RFC 3339 timestamp. Null optional context attributes are treated as absent. URIs are checked locally, never fetched.

Inspect publications using a read-only SQLite client:

```sql
-- .azemu/blob.sqlite
SELECT sequence, topic, body FROM event_grid_events WHERE topic = 'orders' ORDER BY sequence;
```

This is a local data-plane subset, not ARM management. Omit the Event Grid envelope's `topic` property. The emulator stores the published JSON, not a delivery envelope. No automatic retention, SAS tokens, Entra ID or portal integration yet.

## Subscribe a local webhook

Add a `subscriptions` array to a topic in `topics.json`, then restart with the same command and data directory. For example:

```json
[
  {
    "name": "orders",
    "schema": "EventGrid",
    "key": "orders-key",
    "subscriptions": [
      {"name": "billing", "endpoint": "http://127.0.0.1:9090/events"}
    ]
  }
]
```

Run your receiver on port 9090. Only events published **after** subscription creation are eligible. The receiver must answer validation before it gets notifications. Validation is asynchronous: a successful publish confirms SQLite persistence, not delivery.

| Input schema | Receiver validation | Notification POST |
| --- | --- | --- |
| [Event Grid](https://learn.microsoft.com/en-us/azure/event-grid/end-point-validation-event-grid-events-schema) | For `aeg-event-type: SubscriptionValidation`, reply HTTP 200 with JSON `{"validationResponse":"<code>"}`, copying `body[0].data.validationCode`. | One-element JSON array. The emulator supplies the local topic resource ID and missing metadata/data versions. |
| [CloudEvents 1.0](https://learn.microsoft.com/en-us/azure/event-grid/end-point-validation-cloud-events-schema) | Answer OPTIONS with 2xx, `WebHook-Allowed-Origin` equal to `WebHook-Request-Origin` or `*`, and `WebHook-Allowed-Rate: *`. Only unrestricted local rates are supported. | One structured JSON object, `application/cloudevents+json`. |

Return 2xx to acknowledge a notification. Headers include `aeg-event-type: Notification`, `aeg-subscription-name` and `aeg-delivery-count`. The attempt count resets on restart. Topic keys are never forwarded.

- **Loopback only:** use `http://127.0.0.1:PORT/path` for development or HTTPS with `--event-grid-webhook-ca ca.pem` on every start. The receiver certificate must cover 127.0.0.1. No DNS, proxy, redirects, user info or fragments. Endpoint URLs are stored in SQLite; do not embed secrets.
- **Provisioning:** up to 64 subscriptions per database. Names are case-insensitive, 3–64 ASCII letters, digits or hyphens, unique within a topic. Reapplying the same endpoint keeps its cursor. Changing it is rejected. Omitting the file does not unsubscribe. Use `--ephemeral` for disposable receivers.
- **Recovery:** each subscription has an independent cursor. A failure leaves its event pending; other subscriptions can proceed. The local worker times out after five seconds, waits two seconds, then revalidates and retries. Restarting revalidates and resumes from the last acknowledged event. A crash between receipt and cursor commit can duplicate delivery; make receivers idempotent.
- **Scope:** one emulator process per data directory, all events on the topic, same schema for input and output. No filter rules, webhook management API, dead-lettering or Azure retry schedule. A permanently failing event holds up later events for that subscription.

To inspect local progress without exposing URLs:

```sql
SELECT topic, name, cursor FROM event_grid_subscriptions;
```

## Reproduce

From `backend/`, with Python 3.11+ and OpenSSL:

```sh
cargo build --locked
python3 -B tests/event_grid/topics.py target/debug/azemu
python3 -B tests/event_grid/webhooks.py target/debug/azemu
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
venv/bin/python -B "$backend/tests/event_grid/webhooks.py" "$backend/target/debug/azemu" --sdk
```

The runtime check reads back the SDK payloads from SQLite for both schemas. It also checks restart, idempotent setup, conflicting definitions, topic isolation, concurrent batches and rejected requests.

## Phase 2 closure · macOS ARM64

Python 4.22.1 (`azure-eventgrid`), JavaScript 5.12.0 (`@azure/eventgrid`) and .NET 5.0.0 (`Azure.Messaging.EventGrid`) passed both publication schemas against the running emulator. A test-only SQLite trigger aborted the second insert in a valid batch; neither event persisted. Eight two-event publications from four workers retained each pair in order.

Local debug comparison: 1,000 events (954,890 bytes) per request, one warm-up and 15 sequential timed requests per build, each with a fresh loopback TLS connection. Median time through HTTP response was 22.10 ms on `15ce1be` and 22.26 ms after validation changes. All 16,000 events per build matched on readback. These are local observations, not a throughput guarantee. The permanent test reports one batch time without a hardware-dependent threshold.
