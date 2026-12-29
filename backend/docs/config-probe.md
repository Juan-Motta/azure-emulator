# Configuration v0.4 · phase 1: SDK connectivity

This is a test fixture, not a new `azemu start` service. One Rust example serves two fixed reads on an ephemeral IPv4 loopback port. No configuration database, credentials from Azure, CRUD or portal integration are required. The TLS listener and App Configuration signature verifier are shared with the optional App Configuration endpoint. The [Key Vault Secrets endpoint](key-vault.md) shares the probe’s local Bearer challenge.

## Results

The six official clients read the expected value over HTTPS and received HTTP 401 when retried with an incorrect credential. The harness also rejected the server certificate without the temporary CA. Tested on macOS arm64:

| Runtime | Key Vault Secrets | App Configuration |
| --- | --- | --- |
| Python 3.14.10 | azure-keyvault-secrets 4.12.0 | azure-appconfiguration 1.10.1 |
| Node.js 26.13.0 | @azure/keyvault-secrets 4.12.0 | @azure/app-configuration 1.13.2 |
| .NET SDK 11.0.101 | Azure.Security.KeyVault.Secrets 4.12.0 | Azure.Data.AppConfiguration 1.11.2 |

## Reproduce

From `backend/`, use a fresh temporary directory and an environment without cloud or package registry credentials. Requires OpenSSL, Rust, Python, Node.js and the .NET SDK. The package installs and first NuGet restore require public package access.

```sh
cargo build --locked --example config_probe
binary="$PWD/target/debug/examples/config_probe"
work=$(mktemp -d)
cp tests/config/* "$work/"
cd "$work"
export HOME="$work/home" DOTNET_CLI_HOME="$work/home" NUGET_PACKAGES="$work/packages"
export DOTNET_GENERATE_ASPNET_CERTIFICATE=false DOTNET_CLI_TELEMETRY_OPTOUT=1
mkdir -p "$HOME"
python3 -m venv venv
venv/bin/python -m pip install azure-keyvault-secrets==4.12.0 azure-appconfiguration==1.10.1
npm install --no-save --ignore-scripts --no-audit --no-fund @azure/keyvault-secrets@4.12.0 @azure/app-configuration@1.13.2
venv/bin/python -B probe.py "$binary"
```

The C# file pins its packages. The harness starts and terminates its own server and removes the temporary certificate and keys. Remove the temporary SDK directory after testing. The .NET CLI may also cache file builds in its user runfile cache.

## What to carry forward

- **TLS:** the server certificate includes the IP address in its SAN. Python and Node trust the temporary CA only in their client processes. .NET uses a custom root on its HTTP handler. No system trust changes or accept-all certificate callbacks.
- **Key Vault:** `GET /secrets/demo` (with or without trailing slash) issues a [Bearer challenge](https://learn.microsoft.com/en-us/azure/key-vault/general/authentication-requests-and-responses). A test credential returns a fixed local token without contacting the advertised authority. The clients disable only the challenge resource/domain match because loopback is not a vault.azure.net subdomain. Never use that exception with real credentials. This is not Entra ID, JWT validation or authorization.
- **App Configuration:** `GET /kv/demo` checks the [HMAC signature](https://learn.microsoft.com/en-us/azure/azure-app-configuration/rest-api-authentication-hmac), the empty body digest, host with port, raw path and query, and a 15-minute clock window. .NET signed `Date`; Node and Python signed `x-ms-date`. Python used a month-first fractional timestamp. Parse for freshness but sign the original bytes. Do not reuse the Storage signature string.
- **Scope:** both values and credentials are public fixtures. Clients sent API version `2026-04-01`; the fixture does not implement API version negotiation or promise general compatibility. Test writes, pagination and versioned secrets separately in later phases.
