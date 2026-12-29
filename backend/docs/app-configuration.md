# App Configuration · local key-values

Run a single HTTPS configuration store alongside Blob. Queue, Table and the portal are optional and keep their existing ports. No Azure login, external identity provider or Docker is needed.

With [local identity](identity-probe.md#connect-a-client), clients can also use a service-specific Bearer JWT. The HMAC examples below work in either mode and are not restricted by [JWT roles](identity-probe.md#local-roles).

## Start

From `backend/`, use a PEM server certificate valid for IP address `127.0.0.1` and its private key. For a disposable one-day certificate, reuse the [SDK probe](config-probe.md) helper with Python and OpenSSL:

```sh
tls=$(mktemp -d)
helper="$PWD/tests/config"
(cd "$tls" && PYTHONPATH="$helper" python3 -B -c 'from probe import certificate; certificate()')
echo "Client CA: $tls/ca.pem"
cargo run --locked -- start --app-config-port 10004 \
  --tls-cert "$tls/server.pem" --tls-key "$tls/server.key"
```

Keep the keys in the temporary directory. Give clients only `ca.pem`, not the private keys. Remove the directory after stopping the server. Keep the same `--data-dir` across starts to reuse data. Use port `0` for an available port. The App Configuration URL prints after Storage and before the optional vault URL; use the actual port in this connection string:

```text
Endpoint=https://127.0.0.1:10004;Id=local;Secret=bG9jYWw=
```

This is a **public test credential**. Other local processes can use it. Settings are stored in plaintext in SQLite. Never use production credentials or secrets. The portal does not enable or manage this endpoint.

## Try a Python client

With `azure-appconfiguration` installed, set `REQUESTS_CA_BUNDLE` to the printed CA path in the client process. Do not disable TLS verification.

```python
from azure.appconfiguration import AzureAppConfigurationClient, ConfigurationSetting

connection = "Endpoint=https://127.0.0.1:10004;Id=local;Secret=bG9jYWw="
with AzureAppConfigurationClient.from_connection_string(connection) as client:
    client.set_configuration_setting(ConfigurationSetting(key="Api:Timeout", label="dev", value="30"))
    print(client.get_configuration_setting(key="Api:Timeout", label="dev").value)
```

## Key Vault references

Start both listeners with the certificate from [Start](#start). Use stable ports when reusing the same data directory: a reference contains the full vault URL.

```sh
cargo run --locked -- start --app-config-port 10004 --vault-port 10003 \
  --tls-cert "$tls/server.pem" --tls-key "$tls/server.key" --data-dir "$tls/state"
```

[As in Azure](https://learn.microsoft.com/en-us/azure/azure-app-configuration/use-key-vault-references-dotnet-core), the setting holds a URI, not the secret. Its content type is `application/vnd.microsoft.appconfig.keyvaultref+json;charset=utf-8` and its string value contains JSON such as `{"uri":"https://127.0.0.1:10003/secrets/demo"}`. The client or configuration provider reads the secret separately.

With the [Python SDKs](config-probe.md#reproduce) installed, set `REQUESTS_CA_BUNDLE` to the printed CA path in a second shell. Use only synthetic data and the local credential below. The challenge exception is for loopback only; TLS verification remains enabled.

```python
import time
from azure.appconfiguration import AzureAppConfigurationClient, SecretReferenceConfigurationSetting
from azure.core.credentials import AccessToken
from azure.keyvault.secrets import KeyVaultSecretIdentifier, SecretClient

class LocalCredential:
    def get_token(self, *scopes, **kwargs):
        return AccessToken("local-token", int(time.time()) + 300)

url = "https://127.0.0.1:10003"
vault = SecretClient(url, LocalCredential(), verify_challenge_resource=False)
app = AzureAppConfigurationClient.from_connection_string(
    "Endpoint=https://127.0.0.1:10004;Id=local;Secret=bG9jYWw=")

first = vault.set_secret("demo", "sample-one")
app.set_configuration_setting(SecretReferenceConfigurationSetting(
    key="Demo:Secret", secret_id=f"{url}/secrets/demo"))
vault.set_secret("demo", "sample-two")

setting = app.get_configuration_setting(key="Demo:Secret")
secret = KeyVaultSecretIdentifier(setting.secret_id)
if secret.vault_url != url:
    raise ValueError("Unexpected vault")
assert vault.get_secret(secret.name, secret.version).value == "sample-two"
```

Use `secret_id=first.id` instead to pin the original version and expect `sample-one`. Rotation does not change the setting's ETag. To pick up a rotation, read the unversioned secret again; refreshing only changed settings is not enough. A disabled secret returns 403 from Key Vault, not from App Configuration.

The [combined SDK suite](key-vault.md#sdk-examples-and-regression-tests) writes both labels in Python and reads them from [JavaScript](../tests/config/vault.cjs) and [.NET](../tests/config/vault.cs). It also exercises the [.NET configuration provider](https://learn.microsoft.com/en-us/azure/azure-app-configuration/reload-key-vault-secrets-dotnet). Register the local SecretClient, set `SetSecretRefreshInterval` and trigger `RefreshAsync()` from the application after the interval. The provider resolves the new version without rewriting the setting. The interval alone does not schedule background polling.

## Supported subset

- [Key-value REST operations](https://learn.microsoft.com/en-us/azure/azure-app-configuration/rest-api-key-value): `GET`, `PUT` and `DELETE /kv/{key}`. A key and its optional label identify a setting. Both are case-sensitive. After URL decoding, keys containing `%` or equal to `.` or `..` are rejected with 400. Omitting the label on a single item selects the unlabeled value. PUT replaces the setting. Values and content types may be null; tags are stored with the value.
- Single-item ETags: one quoted tag or a wildcard (`*` or `"*"`). Use `If-None-Match: "*"` to create only if absent and `If-Match: "*"` to update only if present. Failed write preconditions return 412 without changing the stored value or ETag. Unsupported ETag lists are rejected with 400 without changing the setting. Matching conditional reads can return 304. Deleting an absent setting without conditions returns 204.
- `GET /kv` lists all labels. Filter by `key` and `label` using up to five comma-separated exact values or one trailing wildcard. For example, `/kv?key=Api*&label=%00&api-version=1.0` lists unlabeled keys beginning with Api. Follow the relative `@nextLink` or `Link` header for pages of 100, ordered by key and label.
- [HMAC authentication](https://learn.microsoft.com/en-us/azure/azure-app-configuration/rest-api-authentication-hmac) covers method, raw path and query, date, host with port and SHA-256 body hash. The local verifier accepts the signed header sequences used by the tested clients. Keep clocks within 15 minutes.
- Limit: 10 KiB of decoded key, label, value, content type and tags combined; 80 KiB maximum request body. Every authenticated key-value request requires exactly one nonblank [`api-version`](https://learn.microsoft.com/en-us/azure/azure-app-configuration/rest-api-versioning). Missing, blank or duplicate versions return 400 before reading or modifying settings. The emulator preserves the version on continuation links but does not negotiate releases.

Historical GETs (`Accept-Datetime`) and conditional lists (`If-Match` or `If-None-Match` on `GET /kv`) return **501 Not Implemented**. The emulator does not silently substitute current or unconditional results.

No tag filtering, escaped filter expressions, field projection, revisions, locking, snapshots, feature management, server-side Key Vault resolution or ARM provisioning for this service yet. A list is not a snapshot across requests.

## Phase 2 validation — closed locally

`cargo test --locked app_config::tests` covers both wildcard forms, invalid keys, unsupported reads, malformed ETag lists, concurrent updates and pagination. Signed HTTPS checks against the release build confirmed that rejected requests preserved stored data. Four writes using the same ETag produced one success and three 412 responses.

The three SDK scenarios below passed, including the 101-item cross-client listing after restart. This closure covers the documented subset only; it does not include Key Vault integration.

## SDK regression suite

Run from `backend/` with OpenSSL, Python 3.11+, Node.js and a file-based .NET SDK. SDK packages are test-only. The first run needs public package access or a populated cache.

```sh
cargo build --release --locked
binary="$PWD/target/release/azemu"
work=$(mktemp -d)
cp tests/config/probe.py tests/config/app_config.* "$work/"
cd "$work"
export HOME="$work/home" DOTNET_CLI_HOME="$work/home" NUGET_PACKAGES="$work/packages"
export DOTNET_GENERATE_ASPNET_CERTIFICATE=false DOTNET_CLI_TELEMETRY_OPTOUT=1
mkdir -p "$HOME"
python3 -m venv venv
venv/bin/python -m pip install azure-appconfiguration==1.10.1
npm install --no-save --ignore-scripts --no-audit --no-fund @azure/app-configuration@1.13.2
venv/bin/python -B app_config.py "$binary"
```

The runner reuses the temporary CA helper from phase 1. It starts the real CLI twice and checks invalid startup arguments, unsigned writes, wrong credentials, persistence, labels, metadata and stale ETags. Python writes 101 values before restart; Python, JavaScript and .NET (Azure.Data.AppConfiguration 1.11.2) must each list them in order across two pages and complete their own CRUD cycle. The CLI never contacts Azure. Remove the temporary SDK directory after the run.
