# Key Vault Secrets · v0.4 phase 3

**Use synthetic values only.** SQLite stores values in plaintext. By default anyone with local access can use the public test token. This is not a secret manager. Never use cloud credentials, a real vault endpoint or production data.

The examples below use the default mode. Adding [local identity](identity-probe.md#connect-a-client) replaces `local-token` with a required, vault-specific JWT. The [local reader role](identity-probe.md#local-roles) can read secret values; use `none` to deny access.

## Start locally

From `backend/`, with OpenSSL and Python installed:

```sh
helper="$PWD/tests/config"
tls=$(mktemp -d)
(cd "$tls" && PYTHONPATH="$helper" python3 -B -c 'from probe import certificate; certificate()')
echo "Temporary CA: $tls/ca.pem"
cargo run --locked -- start --vault-port 10003 --tls-cert "$tls/server.pem" --tls-key "$tls/server.key" --data-dir "$tls/state"
```

Keep the printed CA path for the client. Add `--app-config-port 10004` to serve both protocols with the same PEM pair, or use port 0 for an assigned port. Reuse the data directory across restarts. Stop with Ctrl+C and discard the temporary directory when finished.

In another shell, set `ca` to the printed path:

```sh
url='https://127.0.0.1:10003/secrets/demo?api-version=7.4'
curl --cacert "$ca" -H 'Authorization: Bearer local-token' -H 'Content-Type: application/json' -X PUT -d '{"value":"sample"}' "$url"
curl --cacert "$ca" -H 'Authorization: Bearer local-token' "$url"
```

## Contract

- PUT creates a version. GET reads the latest or a specific version. Names are case-insensitive (1–127 ASCII letters, digits or hyphens); values are strings up to 25 KiB.
- PUT and PATCH allow up to 15 tags, 512 characters per tag name or value and 255 characters for `contentType`. Exceeding a limit returns 400 without changing the stored version.
- PATCH changes metadata without rotating the value. Disabled versions return 403. Expiration and not-before dates are metadata, not access controls.
- List active names, versions or deleted secrets without values. Follow `nextLink` for additional pages (up to 25 items per page).
- Delete hides all versions and reserves the name. Recover restores them together. Purge removes all versions permanently from the API. No automatic retention timer or secure erasure.
- Every request requires one nonblank `api-version` query parameter. The emulator does not distinguish between releases. No cloud Entra ID, Azure RBAC, keys, certificates API, server-side reference resolution, ARM deployment or portal support for secrets.

## SDK examples and regression tests

See [Python](../tests/config/vault.py), [JavaScript](../tests/config/vault.cjs) and [.NET](../tests/config/vault.cs). Each uses a fixed credential answering the Bearer challenge without contacting Azure. Only the challenge resource/domain check is disabled for loopback. Certificate verification stays enabled using a temporary CA.

Follow the [isolated SDK setup](config-probe.md#reproduce), replacing the build and binary assignment with `cargo build --locked --release` and `binary="$PWD/target/release/azemu"` before changing directories. Replace the final probe command with:

```sh
venv/bin/python -B vault.py "$binary"
```

The .NET file also restores `Microsoft.Extensions.Configuration.AzureAppConfiguration` 8.6.1 for testing only. Allow at least one minute for its secret refresh interval, plus package restore and startup. The Python runner allows 180 seconds for the .NET process.

The runner starts a temporary vault, restarts it alongside App Configuration and runs all three clients against the same data. Install both service SDKs for each language as shown in the setup. The second run also exercises [Key Vault references](app-configuration.md#key-vault-references). It checks invalid credentials, version reads, metadata, pagination, deletion across restart, recovery and purge.
