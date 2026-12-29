# Roadmap

Milestones describe scope, not release promises. Only claim SDK compatibility for specific versions and scenarios exercised against a running server.

| Milestone | Exit scenario |
| --- | --- |
| 0.1 · Blob ([closed locally](v0.1.md)) | [SDK checks](../README.md#reproduce-checks) cover create, upload, list, download and delete with Shared Key in .NET, Python and JavaScript. Python also verifies persistence across restarts. |
| 0.2 · Storage and portal ([closed locally](v0.2.md)) | [Queue](queue.md#closure-evidence) and [Table](table.md#closure-evidence) subsets closed locally with Python, JavaScript and .NET. [Blob, Queue and Table explorers](../../frontend/README.md) available. Cross-service checks passed locally. |
| 0.3 · Infrastructure ([closed locally](v0.3.md)) | [Preview, provision and start](deployment.md) from ARM JSON or Bicep. Cross-format persistence and all nine Storage SDK scenarios passed. |
| 0.4 · Configuration ([closed locally](v0.4.md)) | [App Configuration](app-configuration.md) and [Key Vault Secrets](key-vault.md) over HTTPS. Latest and pinned references in three SDK pairs, .NET provider refresh and mixed-service persistence verified. |
| 0.5 · Cosmos DB for NoSQL ([closed locally](v0.5.md)) | [Gateway, partitioned CRUD and basic SQL](cosmos.md) verified with Python, JavaScript and .NET. [Visual explorer](../../frontend/README.md#try-cosmos-db-for-nosql), concurrent writes and restart across six services verified. |
| 0.6 · Service Bus ([closed locally](v0.6.md)) | Queues, topics and match-all subscriptions, SQLite recovery, AMQP messaging and optional .NET administration. Lock expiry, renewal, abandon, delivery counts, TTL and dead-letter handling. Visual resource management, text sends and active/DLQ peek. Three SDKs and seven-service restart verified. |
| 0.7 · Local identity ([closed locally](v0.7.md)) | [Local roles](identity-probe.md#local-roles) for Key Vault and App Configuration. Verified three SDK stacks, JWT expiry, concurrent access, migration and mixed-service restart with and without identity. |
| 0.8 · Test tools ([closed locally](v0.8.md)) | [Ephemeral startup](testing.md), dynamic ports, JSON discovery, fixtures for seven services, isolated test commands and deterministic Storage failures. Verified concurrent runs, cleanup, Python SDK retries and mixed-service restart. |
| 0.9 · Compatibility | [Phase 1 closed locally](compatibility.md): one binary, nine Storage SDK checks, REST smoke tests, JSON reports and cancellation cleanup. [Phase 2 closed locally](compatibility.md#storage-retries-and-concurrency-phase-2): per-attempt HTTP checks, retry exhaustion, recovery and concurrent operations across all nine Storage SDKs. [Phase 3 closed locally](compatibility.md#configuration-and-local-identity-phase-3): nine HTTPS SDK checks for App Configuration, Key Vault Secrets and local identity, with loopback proxy isolation and dependency checks. [Phase 4 closed locally](compatibility.md#cosmos-db-for-nosql-phase-4): Cosmos DB Gateway discovery, partitions, conditional writes, ETag consistency and SQL page boundaries. [Phase 5 closed locally](compatibility.md#service-bus-phase-5): isolated AMQP checks for queues, lock renewal, dead-letter contents and extra deliveries in subscriptions and DLQs (24 SDK rows total). [Phase 6 closed locally](resources.md): startup, peak RSS, CPU time, throughput and latency across eight workloads. [Phase 7](compatibility.md#native-platform-checks-phase-7): native checks for macOS, Linux and Windows. Verified on macOS, runner subset tested on Linux. Full Linux and Windows checks pending, including descendant cleanup and repeated SQLite shutdown. |
| 1.0 · Distribution | Ship documented contracts and native binaries across supported platforms. |

The v0.1 scope is limited to the [documented Blob subset](blob-checks.md), not full Azure parity.
Before expanding Blob coverage, track SDK gaps, negative tests and memory under concurrent requests. Prioritize staged blocks, streaming, metadata, conditional operations and SAS by observed client needs.

## Portal milestones

1. **Closed locally:** optional single-binary portal, storage navigation, endpoints, connection string and SDK examples.
2. **Closed locally:** [Blob explorer](../../frontend/README.md#blob-explorer-closure). Create and delete containers, browse virtual folders, filter by prefix, upload, inspect, preview, copy URLs, download and conditionally delete blobs.
3. **Closed locally:** [Queue explorer](../../frontend/README.md#queue-explorer-closure). Browse via Peek, send, explicitly receive, update and delete with the latest receipt. Clear and queue deletion reject stale confirmations after recreation.
4. **Closed locally:** [Table explorer](../../frontend/README.md#table-explorer-closure). Key lookup, partition filters, typed edits, generation-checked inserts and bounded pages.
5. **Closed locally:** [cross-service browser regressions, accessibility and resource measurements](v0.2.md).

## Infrastructure milestones

1. **Closed locally:** shared transactional create operations and service name validation.
2. **Closed locally:** `azemu deploy` for a [local ARM JSON subset](deployment.md), string parameters, nested or flat Storage declarations, preflight and additive provisioning.
3. **Closed locally:** optional official Bicep CLI, [real template](../examples/main.bicep), bounded string expressions and dependency validation. CLI tests compare repeated Bicep, compiled JSON and handwritten JSON deployments and cover parameter descriptions, flat dependencies and existing service parents.
4. **Closed locally:** [read-only preview and startup provisioning](deployment.md#preview-and-start) for ARM JSON and Bicep.
5. **Closed locally:** [equivalence, persistence, resource use, portal and SDK compatibility](v0.3.md). The next milestone is v0.4 configuration.
