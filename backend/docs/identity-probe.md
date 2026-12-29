# Local identity · v0.7

[Integrated validation and release measurements](v0.7.md) · closed locally.

Use one local application to access Key Vault and App Configuration over HTTPS. No Azure account or cloud credentials are needed. This is a single-tenant client credentials flow, not a user login.

## Start

From `backend/`, use a private data directory and a certificate valid for IP address `127.0.0.1`. For a temporary certificate use the [existing TLS helper](cosmos.md#start). The following commands assume its `$tls` directory is available:

```sh
cargo build --locked
target/debug/azemu identity create-app --data-dir .azemu
target/debug/azemu start --port 0 --identity-port 8443 --vault-port 10003 --app-config-port 10004 --data-dir .azemu \
  --tls-cert "$tls/server.pem" --tls-key "$tls/server.key"
```

Each `create-app` registers a **new** application and prints JSON with `tenant_id`, `client_id` and `client_secret` once. Keep the output private. Do not commit it or put it into shared logs. Registration works while the authority is running. If the secret is lost, register another application; this does not revoke the old one.

Use the printed HTTPS URL as the SDK authority (here `https://127.0.0.1:8443`), **not** the issuer URL. Trust the local CA only in the client. Use the same data directory and port on restart to preserve both the signing key and the issuer. Port 0 picks an available port, which can change the issuer. Without `--identity-port` the server does not open the identity database.

Keep `identity.sqlite` private: it contains the unencrypted signing key. The repository ignores directories named `.azemu` at any depth. If you choose another data directory, keep it outside version control.

## Connect a client

| Service | Without `--identity-port` | With `--identity-port` |
| --- | --- | --- |
| Key Vault (`https://127.0.0.1:10003`) | `Bearer local-token` | Local JWT only; the challenge identifies the local tenant |
| App Configuration (`https://127.0.0.1:10004`) | HMAC connection string | Local JWT or the same HMAC connection string |

Pass the same `ClientSecretCredential` to both service clients. The SDK requests separate tokens for each service. For loopback only, disable cloud instance discovery and the vault challenge domain check, **not TLS verification**. See the runnable [Python](../tests/identity/client.py), [JavaScript](../tests/identity/client.cjs) and [.NET](../tests/identity/client.cs) examples.

## Local roles

Use JWT credentials to test application permissions. From `backend/`, register a client that can read secrets and manage settings:

```sh
target/debug/azemu identity create-app --data-dir .azemu --vault reader --app-config writer
```

| Local role | Allowed operations in the selected service |
| --- | --- |
| `none` | No data access. The authority still issues a token. |
| `reader` | GET, including lists, versions and secret values |
| `writer` | All supported operations, including delete, recovery and purge where available |

Roles cover the whole local service, not individual secrets or keys. These are emulator roles, not Azure role names or assignments. **If you specify one role at registration, the other defaults to `none`.** For compatibility, existing applications and `create-app` without either flag have `writer` on both services.

To replace both roles, use the printed client ID and the same data directory. Both options are required. No restart or new secret is needed.

```sh
target/debug/azemu identity set-roles "$CLIENT_ID" --data-dir .azemu --vault none --app-config reader
```

- Request a **new token** to see changes. An SDK may reuse a cached JWT for up to five minutes. Tokens issued before phase 4 lack a role and must be refreshed.
- A valid token without permission returns **403**. Missing, expired or wrong-service tokens return **401**.
- Roles only apply to local JWTs. The public App Configuration HMAC key still grants full access. The fixed Vault token only works without identity. Use synthetic data only; this is not an isolation boundary.

## Contract

Use the tenant returned by `create-app` in place of `{tenant}`.

| Request | Result |
| --- | --- |
| `GET /{tenant}/v2.0/.well-known/openid-configuration` | Issuer, token endpoint and public key set URI |
| `GET /{tenant}/discovery/v2.0/keys` | One public RSA signing key; match the JWT header's `kid` |
| `POST /{tenant}/oauth2/v2.0/token` | Form fields `grant_type=client_credentials`, `client_id`, `client_secret`, `scope` |

Request `https://vault.azure.net/.default` for Key Vault. App Configuration accepts `https://azconfig.io/.default` and `https://appconfig.azure.com/.default` because SDKs can select different scopes on loopback. These identify audiences, not network destinations. A successful response contains `token_type=Bearer`, `expires_in=300` and a signed RS256 JWT. Request another token to renew. Clients must verify the signature, issuer, audience and lifetime, not just decode the payload. The local issuer is `https://127.0.0.1:<port>/{tenant}/v2.0`. The audience is the scope without `/.default`.

The application ID identifies both subject and authorized party in this local subset. No delegated users, interactive authorization, refresh tokens, Azure role assignments, immediate revocation or automatic key rotation. The authorization endpoint in metadata is for SDK discovery only. See [architecture](architecture.md#local-identity) for key handling.

## Reproduce on macOS

From `backend/`, use a clean environment without Azure or registry credentials. Requires Rust, OpenSSL, Python, Node.js, .NET 10+ and macOS `sandbox-exec`. Only package installation and build/restore need public registries. Use a new temporary directory; remove it after testing.

```sh
root=$PWD
work=$(mktemp -d)
export CARGO_TARGET_DIR="$work/target" CARGO_HOME="$work/cargo"
export NUGET_PACKAGES="$work/packages" DOTNET_CLI_HOME="$work"
export DOTNET_CLI_TELEMETRY_OPTOUT=1 TMPDIR="$work"
cargo build --locked
cp tests/identity/client.* "$work/"
cd "$work"
python3 -m venv v
v/bin/python -m pip install azure-identity==1.27.1 azure-keyvault-secrets==4.12.0 azure-appconfiguration==1.10.1
npm install --ignore-scripts @azure/identity@4.14.1 @azure/keyvault-secrets@4.12.0 @azure/app-configuration@1.13.2
dotnet project convert client.cs -o client
dotnet build client/client.csproj -o out

# Execution only: the SDKs and server inherit the outbound IP restriction.
PYTHONPATH="$root/tests" sandbox-exec -f "$root/tests/identity/loopback.sb" \
  v/bin/python -B "$root/tests/identity/check.py" "$work/target/debug/azemu"
```

The .NET client runs from the compiled DLL without a restore. The [network profile](../tests/identity/loopback.sb) permits loopback and local Unix sockets. On other operating systems, use an equivalent isolated environment with loopback enabled before running the same Python command. Running Python alone does not enforce network isolation.

The [HTTP checks](../tests/identity/check.py) verify the Bearer response, `no-store`, required fields, repeated parameters, mixed credentials, invalid scope and the distinction between missing and unsupported grants. Only form-based client authentication is accepted.

The runner starts and stops the authority, rejects its untrusted certificate before running the clients, and gives the temporary CA to each process. Each client uses an application created in a disposable data directory, requests `https://vault.azure.net/.default` and checks a five-minute token and an `invalid_client` response with a wrong secret. Each client also writes and reads a secret and a setting. The runner checks HMAC alongside JWT, rejects cross-service and malformed tokens and confirms that the fixed vault token no longer works.

## Observed behavior

All three official [client credentials](https://learn.microsoft.com/en-us/entra/identity-platform/v2-oauth2-client-creds-grant-flow) clients passed on macOS with non-loopback outbound IP connections blocked during execution. Instance discovery is disabled **only** for the explicitly configured local authority. TLS verification stays enabled. Instance discovery and tenant metadata discovery are different requests.

| Client | Tenant metadata behavior |
| --- | --- |
| [Python](../tests/identity/client.py) · azure-identity 1.27.1 | Requested the tenant configuration before obtaining a token. |
| [Node.js](../tests/identity/client.cjs) · @azure/identity 4.14.1 | Requested configuration and rejected metadata missing `jwks_uri`. |
| [.NET](../tests/identity/client.cs) · Azure.Identity 1.21.0 | Posted directly to the token endpoint. The test separately checks issuer, token endpoint and key set URL over HTTPS. |

The former phase 1 fixture credential is rejected. The regression migrates a phase 3 registration, creates a default and a restricted application, then registers eight more in parallel. It checks denied reads and writes, role changes, cached tokens and both App Configuration audiences. It verifies signed tokens against the public JWKS for all supported audiences, then forces the process to stop after the writes complete. On the same port and data directory, all eleven applications must obtain fresh tokens, the original token must still verify and SQLite must pass its integrity check with exactly one signing key. This tests recovery of committed data, not interruption during a write.
