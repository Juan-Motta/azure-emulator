# Architecture: reproduce the client contract

Run one Rust process on loopback. A client should change its connection settings, not its business logic. Match HTTP status, headers, XML, authentication and state transitions before adding another service. Never forward an unknown operation to Azure.

## Startup and test isolation

The CLI binds listeners on loopback and collects their actual addresses before announcing endpoints. Text and JSON share one ordered list; individual services do not print startup URLs. [Ephemeral mode](testing.md) changes only the data root, default ports and shutdown handling. The CLI prepares the template before creating temporary storage. It can interrupt Bicep, but never drops an in-flight database initialization on a shutdown signal. A pending shutdown takes priority over publishing endpoints. The temporary directory outlives the Tokio runtime so connection tasks stop before cleanup. No second storage implementation, port scan or discovery server is needed.

[Test commands](testing.md#run-a-test-command) reuse endpoint discovery and run alongside the server on the existing Tokio runtime. The CLI waits for the child, server failure or shutdown. Cancellation shares process-group cleanup with Bicep. On Unix, the runner observes exit with `waitid(WNOWAIT)`, stops remaining group members and only then reaps the leader. This keeps the group ID reserved while workers may still hold output pipes open. Only listeners with requested failures carry a shared atomic counter in request extensions. Storage checks it after authentication and returns the usual service error before dispatching the operation. No database state or global failure configuration is involved.

[Storage fixtures](testing.md#storage-fixtures) add resource names to the existing deployment plan. A bounded counting pass precedes typed JSON decoding. Blob uploads use the signed in-process handler. Queue and Table reuse message insertion and entity validation without constructing HTTP requests per record. They share one SQLite transaction on a single connection; the insert-only Table path rejects duplicate keys instead of upserting. Only ephemeral startup can use this path, and discovery waits for every write. Cancelling the load closes the pool before temporary storage is removed.

All fixture sections use the same schema error handling. The loader reports the location instead of forwarding deserializer messages that may quote entire input values. Validation errors use service labels, indexes and status codes rather than resource names.

[HTTPS fixtures](testing.md#app-configuration-and-key-vault-fixtures) reuse that transaction after initializing the enabled schemas. The loader creates secret versions before settings, using the same validation, metadata and SQL write helpers as the services. It builds versionless references from the actual bound loopback address. Only the fixture loader writes directly during startup; authentication and authorization still apply to client requests.

[Cosmos fixtures](testing.md#cosmos-db-fixtures) create databases, then containers, then documents in that same transaction. The loader passes the generated parent metadata directly to the next write. It shares the Gateway resource builder, partition extraction, document metadata and SQLite write path. A fixture never supplies a previous version, so a conflict cannot turn into an upsert. Nested JSON counts against the file-wide field budget before typed decoding.

[Service Bus fixtures](testing.md#service-bus-fixtures) use the broker's separate `servicebus.sqlite` connection. After checking the expanded message count and UTF-8 byte budget, one transaction creates entities and inserts messages through the same SQL helpers as management and AMQP. The portal and fixtures share text encoding. Subscriptions precede publication, and no receiver needs notification before discovery. There is no distributed transaction: failed starts discard both temporary databases.

## Request path for v0.1

    SDK → HTTP adapter → Shared Key verification → Blob operations → local SQLite
          ↑                                                         |
          └────────── Azure response headers, XML or bytes ──────────┘

The CLI owns startup, storage location and port. The adapter parses path-style account URLs, authorizes requests before reading payloads and maps failures to protocol errors. Storage owns SQL and consistency. Names are data, never filesystem paths. The development key is public: signatures exercise client behavior, not a security boundary. Use synthetic data only.

For small objects, keep bytes and properties together in SQLite: one atomic update, no orphan files or external server. This trades streaming and large uploads for simplicity. Bound each payload and page. Before supporting large blocks, move payloads behind a streaming store and specify staged writes, recovery and cleanup. Measure idle memory, CPU, startup and peak upload memory with fixed fixture sizes; see [Blob checks](blob-checks.md) for measured local reads and remaining limits.

## Queue v0.2: same process, separate endpoint

The optional Queue listener shares the existing pool and file name (`blob.sqlite`) so enabling Queue does not move or rewrite Blob data. Its tables are created only when enabled. The CLI binds both ports before advertising either. Both handlers use `auth.rs` for Shared Key and `storage.rs` for bounded body reads, HTTP connection reuse, request IDs, errors, name validation and XML escaping.

Each service supplies its own body limit. The shared reader enforces a five-second timeout. If a request is rejected with unread bytes or a read stops at the time or size limit, the response signals `Connection: close` so the client can reconnect. A fully consumed body allows reuse even when validation fails.

Queue captures the queue generation before reading a send request, then releases the connection while parsing bounded XML. A conditional insert checks both name and generation in one statement. A duplicate create keeps the current generation; a recreation gets a fresh UUID. On upgrade, existing names retain a reserved empty generation until recreated. The migration adds a column without replacing queues, messages or receipts.

An immediate SQLite transaction reserves the writer before checking the queue or receipts. Each operation uses one timestamp for expiry and visibility. Reads and mutations exclude expired messages in SQL, so correctness never depends on physical cleanup. On successful sends and reads a bounded delete uses the (queue, expires) index, which replaces the global expiry index on first Queue startup. Receipt rotation, visibility and delivery count commit together before the response. Deletion compares the receipt in a transaction too. This serializes short operations across both services, trading throughput for a simple consistency model. No broker, scheduler or separate runtime is needed. See the [Queue contract](queue.md).

## Table v0.2: JSON and keyed entities

Table uses the same listener setup, SQLite pool, development key, date window, signature verification, bounded HTTP reads and connection handling. Its signing string differs from Blob and Queue, and its adapter returns JSON instead of XML. No service registry or separate database is needed.

SQLite stores each entity as a JSON document under a composite primary key (table ID, PartitionKey, RowKey). A table ID is never reused, so an in-flight write cannot target a recreated table. Read the body before starting a write transaction. Compare the ETag and apply the mutation inside one immediate transaction to prevent lost updates. Table deletion cascades only to that table's entities. Use indexed key ranges for continuation instead of offsets. See [Table contract and limits](table.md).

## Cosmos DB for NoSQL

The [optional Cosmos listener](cosmos.md) shares TLS, bounded body reads and the existing SQLite pool. The phase 1 example and the service use the same account handler and signature verifier. Resource signatures bind the method, resource type, case-sensitive name link and date. The adapter does not use Storage Shared Key or its XML error format.

Database names and (database, container) pairs are primary keys. Each row stores a JSON metadata document. A foreign key cascades database removal. Immediate transactions serialize writes, including parent checks and conditional deletion. Lists use an indexed name cursor. Documents use a composite primary key (database, container, typed partition key, ID) and a cascading foreign key to the container. A single transaction checks the current ETag and applies the write. Request body reads finish before the transaction starts. GET loads the stored document. Create and unconditional delete check existence via the primary key. Replace, upsert and conditional delete extract metadata in SQLite instead of materializing the previous document in Rust. SQLite still parses JSON; the on-disk format is unchanged.

The .NET Gateway reads `pkranges` by RID. An expression index locates the container, and the full RID link confirms its parent. One static range uses the container ETag so the next conditional request returns 304. No routing cache or background workers are needed.

Queries share the signed document POST route. Query markers are handled before the write path. A small parser evaluates the supported SELECT subset in Rust; SQLite only receives fixed statements and bound values. The SDK query plan describes the one local range. No schema changes or query service are required.

A read transaction streams rows in primary-key order. An explicit key takes priority. Otherwise, equality on the exact partition path narrows the scan even when cross-partition queries are enabled. Only a query without either constraint needs a cross-partition scan. This optimization does not change the continuation scope. Projections borrow document fields and serialize directly into a bounded response buffer. A result that does not fit is rolled back and retried on the next page. A continuation carries the last returned key, remaining TOP budget and a digest of the container RID, partition scope and request. This detects accidental reuse, not authorization. Each request still requires a valid signature.

## Key Vault Secrets

The optional [vault listener](key-vault.md) shares the TLS acceptor and SQLite pool, not the App Configuration HMAC handler. Validate the requested host and Bearer credential before reading the body. One row holds each version; the insertion sequence selects the latest even for writes in the same second. An immediate SQLite transaction serializes updates, soft deletion, recovery and purge. List queries select metadata without values. No background cleanup runs.

## App Configuration

The optional [App Configuration endpoint](app-configuration.md) uses its own loopback HTTPS listener. It shares TLS and HMAC verification with the phase 1 probe, not Storage Shared Key. Verify the bounded raw body and signed URI before parsing JSON or decoding keys. The request handler takes the same SQLite pool as Storage. A composite primary key identifies each (key, label); a single JSON document holds its value and metadata. Unlabeled settings use an empty label in SQLite and null on the wire. Conditional writes check the ETag and modify the document within one immediate transaction. Lists resume after the last key-label pair.

[Key Vault references](app-configuration.md#key-vault-references) use the existing setting value and content type. App Configuration never follows the URI or reads the vault table. The client makes an independently authenticated Key Vault request. Rotating a secret does not write a setting or change its ETag.

## Local identity

The [local authority](identity-probe.md) shares the loopback TLS server and SQLite connection options. It uses a separate `identity.sqlite` so registration does not initialize Storage. Applications have random 256-bit secrets. Only their SHA-256 digests are stored. The private RSA-2048 signing key is generated on first authority startup under an immediate SQLite transaction and loaded into memory. An invalid existing key fails startup rather than being silently replaced.

The authority shares one in-memory public verifier with the two HTTPS adapters. Each checks the host and a single Bearer credential against its own audience list before dispatch. Verification uses no SQLite lookup or HTTP call. Without the authority, Key Vault uses the fixed token. App Configuration keeps HMAC in both modes.

The identity store adds both [service roles](identity-probe.md#local-roles) to the application row in the existing startup transaction. A single update replaces the pair. Authentication reads the roles alongside the credential digest and signs only the requested service’s role into the JWT. Both adapters validate the JWT before checking the HTTP method and before reading the body. A missing or unknown role invalidates the token. The tradeoff for no permission lookup per request is that a role change cannot invalidate an already issued JWT.

The database contains **unencrypted private key material**. On Unix it is created with mode 0600; use a trusted private directory on every platform and keep it out of version control. The signing key is independent of the TLS certificate. The public JWK thumbprint determines `kid`. AWS-LC signs using the loaded PKCS#8 key; `jsonwebtoken` handles public keys and validation. No per-token storage, background worker or external identity provider is required. Building the native cryptography dependency requires a C toolchain and may require CMake.

## Local portal

`start --portal` binds a fourth IPv4 loopback listener and embeds the portal assets at compile time. No bundler, runtime asset directory, CDN, polling loop or separate frontend process is needed. The optional listener does not change access to the three storage endpoints.

```text
Browser → app.js → blob.js  → api.js → /api/blob/  → sign_storage → blob::handle
                 → queue.js → api.js → /api/queue/ → sign_storage → queue::handle
                 → table.js → api.js → /api/table/ → sign_table   → table::handle
                 → servicebus.js → api.js → /api/servicebus → service_bus::from_portal → Broker
                 → cosmos.js → api.js → /api/cosmos/ → cosmos::from_portal → cosmos::handle
SDK → service listener → same handler
```

The adapter allows only fixed in-process destinations. It checks the browser host, origin when present and portal header, rewrites the account path and signs with the existing canonicalization code. Service handlers still verify signatures, enforce limits and serialize errors. The UI never opens SQLite. [Transport and header mapping](portal-http.md).

Service Bus opens one broker at startup. AMQP, optional administration and the portal share it. The [portal adapter](portal-http.md#service-bus) reads bounded pages without taking message locks, releases the SQLite connection before decoding bodies and uses the existing broker operations for writes. It needs neither an AMQP client in the browser nor the administration listener.

With `--cosmos-port`, the portal advertises the bound Cosmos endpoint and signs Cosmos requests in process. The account key stays out of the browser. The editor uses the document ID, typed partition key and original ETag for writes. Custom SQL projections are read-only because they can omit any of these fields.

All four explorers share navigation and paging in `app.js`, forms and confirmations in `ui.js`, and the HTTP helper.

`table-view.js` renders a bounded grid and typed editor. The Table client uses JSON and continuation headers. The adapter signs requests with SharedKeyLite. Entity replacement and deletion use the displayed ETag, never a wildcard. Table deletion and entity insertion check the generation from the displayed results. Inserts select the same table ID during the write, so a concurrent replacement cannot receive the old draft.

Portal entity queries read rows incrementally and stop at 32 entities or 4 MiB of serialized JSON. The continuation identifies the first unread key, including when the byte limit ends the page early. This bounds the response, not total process memory. SDK queries retain their row-based limit.

The Queue client keeps XML and receipt rules separate. Navigation, reload and refresh issue only list or peek requests. Only an explicit receive opens the editor. Its receipt stays in memory until the panel closes; an update rotates it. A stale receipt is not retried. Neither receipts nor message bodies are stored in navigation history.

The browser keeps navigation in the URL and ignores stale list responses. Folder navigation uses prefixes and opaque markers rather than loading every blob. HEAD supplies properties and the ETag for conditional preview reads. Untrusted names and text are rendered as text, not HTML. The development key is public: loopback and browser restrictions are not protection from other local processes.

For blob deletion the portal uses the **listing ETag**, not a fresh HEAD that would silently accept a newer version. The handler checks the condition against metadata without reading payload bytes. SQLite deletes only the matching container, name and ETag in one statement. A stale selection returns 412; the browser never retries automatically. Container deletion remains unconditional.

The adapter marks Queue requests in process, not with a client-controlled flag. Queue list and Peek return the generation from the same snapshot as the displayed data. For portal clear and delete, the handler checks it under the existing immediate write transaction before deleting. A migrated empty generation maps to the reserved token `legacy`; recreated queues always receive fresh UUIDs. This reuses the send guard's identity without changing the database or the SDK contract.

## Extension boundaries

- **Data plane:** SDKs and the portal read and write actual service data. Keep service-specific semantics separate.
- **Local control plane:** [`deploy`](deployment.md) accepts ARM JSON without starting listeners. `deployment.rs` resolves string parameters, qualifies child names and validates every resource before opening SQLite. The ARM reader requires JSON objects and rejects duplicate keys during deserialization, before values can be overwritten. It reuses the REST name checks, Blob version generator and create operations. The account and default services are implicit. Only containers, queues and tables become rows; no registry or separate state file is needed.
- **Atomicity:** Blob schema initialization reserves the SQLite writer before inspecting legacy columns to avoid a read-to-write lock upgrade. After initialization, one immediate transaction covers all creates. The same SQL helpers accept a REST pool or a transaction connection. A name conflict means “existing” to deployment; each REST handler retains its own status code. Report changes only after commit.
- **Preview and startup:** `deploy --preview` bypasses schema initialization and checks names in one read-only SQLite transaction. Missing storage means all targets are new. `start --template` applies the same ordered plan as `deploy` and reuses the pool for serving. Listener selection stays independent of resource declarations.
- **Bicep:** only a `.bicep` path starts the optional official compiler. Its stdout feeds the same strict ARM reader as a JSON file. Resolve bounded string expressions and order declared dependencies before opening SQLite. Logical parents participate in ordering but do not generate writes. See [supported templates](deployment.md).
- **Portal:** keep wire formats in service clients. Redact credentials, message receipts and payloads in any future request traces.

Keep modules in one workspace until independent reuse warrants another crate. No production durability, cloud identity, replication or capacity guarantees.

## Service Bus v0.6: AMQP and durable delivery

[Service Bus](service-bus.md) shares the Tokio runtime, loopback listener setup,
SQLite connection options and bounded HTTP body reader. The opt-in administration
endpoint uses Atom over HTTP. It and the AMQP listener use the same queue IDs.
A recreated name never reuses an old link's identity. Management requires a
namespace SAS; AMQP grants are scoped to the entity path.

Schema version 3 keeps existing queue IDs. A topic is a named publishing
endpoint in the same table; a subscription is a queue with a full AMQP path
and an indexed parent ID. A single SQLite `INSERT ... SELECT` copies the
encoded message to current subscriptions in one transaction. The broker
notifies their receivers and acknowledges the send only after commit. Storing
one payload per subscription costs disk space proportional to fan-out, but
avoids shared-payload reference counting and reuses normal lock, TTL and DLQ
handling. Topic deletion cascades through subscriptions and messages, then
closes the notification channels for all removed IDs.

Schema version 4 validates persisted subscription paths once, inside the startup
transaction. Invalid rows keep their IDs, paths and messages but lose the parent
reference so neither fan-out nor cascading topic deletion can reach them.
The quarantine flag excludes them from active listings and AMQP lookup.
Administration, CBS and AMQP share the subscription parser; only the protocol
layer strips supported AMQP suffixes before checking the base path.

Use a dedicated `servicebus.sqlite` file with one exclusive connection. Only legacy claims without
a usable token or deadline are reset on startup. Enqueue stores AMQP bytes before
accepting the transfer. The SQLite row ID supplies a stable sequence number
across restarts; sequence numbers may have gaps between queues. An indexed
statement claims the oldest available row for PeekLock or deletes it for
ReceiveAndDelete. Both commit before delivery: a row from `RETURNING` alone
is not proof of a successful write. Complete deletes a claimed row before acknowledging the
disposition. No transaction spans socket I/O. Claims outlive the original link, session and process.
A Tokio watch channel per active queue ID signals new or released messages.
An attach subscribes while holding the single SQLite connection so deletion
cannot race the lookup. After deletion commits, closing the channel detaches
old links, including those without credit. No polling timer is needed.

Schema version 2 adds a lock token, deadline, expiry, retry count and dead-letter
metadata in place. Phase 2 rows start with no stored expiry or prior attempts.
The normal queue and DLQ share one table and differ by a flag, so moving a
message is one atomic update, not a copy followed by a delete. The delivery tag
encodes the token in GUID little-endian order. AMQP renewal uses the UUID on
the entity's `$management` link and checks queue, subqueue and deadline.
One broker timer reads the earliest active claim from the partial SQLite
index `deadlines`. With no claims it waits for a notification. New locks have
the same fixed duration, so they cannot precede the current deadline. On
wake-up, settlement checks the token and deadline again: renewal, completion
or an earlier abandon cannot release a different delivery. A database failure
triggers a retry after one second. Sessions only track the outstanding delivery
for AMQP settlement.

Abandon and expiry increment the count atomically. An expired TTL suppresses
automatic DLQ routing; normal receive removes expired, unlocked rows lazily.
A still-valid lock can complete after TTL. DLQ messages have no TTL deadline.
