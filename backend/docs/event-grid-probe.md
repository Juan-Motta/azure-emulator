# Event Grid Basic · v1.1 phase 1

This example checks the publication requests produced by three official SDKs against a fixed loopback fixture. It is **not** an `azemu start` service. It does not store or deliver events, implement SAS tokens or Entra ID, or validate against a live Azure account.

## Phase 1 closed locally · macOS ARM64

| Publisher | Event Grid schema | CloudEvents 1.0 |
| --- | --- | --- |
| Python 3.14.10 · azure-eventgrid 4.22.1 | Passed | Passed |
| Node.js 26.13.0 · @azure/eventgrid 5.12.0 | Passed | Passed |
| .NET SDK 11.0.101 · Azure.Messaging.EventGrid 5.0.0 | Passed | Passed |

Each run represents a [custom topic](https://learn.microsoft.com/en-us/azure/event-grid/post-to-custom-topic) with a single input schema. All clients sent `POST /api/events?api-version=2018-01-01` over HTTPS with `aeg-sas-key`. Even one event arrived as an array. Event Grid used `application/json`; [CloudEvents batches](https://learn.microsoft.com/en-us/rest/api/eventgrid/dataplane/publish-cloud-event-events/publish-cloud-event-events?view=rest-eventgrid-dataplane-2018-01-01) used `application/cloudevents-batch+json`. The probe ignores media type parameters.

Each SDK sent one event, an ordered pair and a request with a wrong key (401). The [Rust example](../examples/event_grid_probe.rs) checks IDs, schema fields and the exact sample data, not arbitrary valid events. Raw HTTP tests assert 200, missing key (401), wrong media type, malformed JSON, empty array and invalid second event (400). These are fixture expectations, not a claim of Azure error parity. The 1 MiB request cap bounds the probe only.

### Regression checks

- The probe accepts a single `api-version=2018-01-01` and an optional schema-specific `overload` in either order: [`EventGridEvent`](https://learn.microsoft.com/en-us/rest/api/eventgrid/dataplane/publish-event-grid-events/publish-event-grid-events?view=rest-eventgrid-dataplane-2018-01-01) or [`cloudEvent`](https://learn.microsoft.com/en-us/rest/api/eventgrid/dataplane/publish-cloud-event-events/publish-cloud-event-events?view=rest-eventgrid-dataplane-2018-01-01). Missing or wrong versions, duplicate parameters, mismatched schemas and unknown parameters return 400 in this fixture.
- Run [check.py](../tests/event_grid/check.py), not the shared harness directly. For each schema it compares the server's accepted SDK requests against one single and one ordered pair per client. The server reports only the fixture SDK label and event count on stdout. Raw REST checks cannot substitute for SDK publications. Removing the JavaScript batch or replacing it with another single in temporary test copies failed as expected.
- The SDK label, sample data and exact request sequence are test assertions, not requirements for future topics. Reuse the transport and query validation, not those fixture constraints.

## Reproduce

From `backend/` in a clean environment without registry or cloud credentials, with OpenSSL, Rust and the runtimes above:

```sh
set -e
cargo build --locked --example event_grid_probe
binary="$PWD/target/debug/examples/event_grid_probe"
work=$(mktemp -d)
cp tests/config/probe.py tests/event_grid/check.py tests/event_grid/client.* "$work/"
cd "$work"
export HOME="$work" NUGET_PACKAGES="$work/packages" DOTNET_GENERATE_ASPNET_CERTIFICATE=false
export DOTNET_CLI_TELEMETRY_OPTOUT=1 PIP_CONFIG_FILE=/dev/null
python3 -m venv venv
venv/bin/python -m pip install azure-eventgrid==4.22.1
npm install --no-save --ignore-scripts --no-audit --no-fund @azure/eventgrid@5.12.0
venv/bin/python -B check.py "$binary"
```

The C# file pins its package. The [shared harness](../tests/config/probe.py) creates a temporary CA per run, verifies that normal system trust rejects the certificate and scopes trust to the clients. It terminates the server and removes the certificate directory. Remove the temporary SDK directory after testing.
