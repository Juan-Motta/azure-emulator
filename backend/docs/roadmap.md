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
| 0.9 · Compatibility ([closed locally](v0.9.md)) | [24 SDK scenarios](compatibility.md) passed on macOS across Python, JavaScript and .NET. Verified [native platform checks](compatibility.md#native-platform-checks-phase-7) on macOS, Linux and Windows, [eight resource workloads](v0.9.md#resource-measurements), isolation and restart recovery. |
| 1.0 · Distribution ([closed](v1.0.md)) | [1.0.0 distribution checks](v1.0.md#final-distribution-checks) passed on five native targets and both Linux Docker architectures. Verified offline upgrade and reinstall, 24 SDK scenarios, regressions and eight resource workloads on macOS ARM64. Not published. |
| 1.1 · Event Grid Basic ([closed locally](v1.1.md)) | [Phase 1 closed locally](event-grid-probe.md): HTTPS, key authentication, REST query validation and server-confirmed publication with three SDKs and two schemas. [Phase 2 closed locally](event-grid.md): opt-in custom topics and atomic SQLite publication. [Phase 3 closed locally](event-grid.md#delivery-and-recovery): persistent subscriptions, local webhooks, bounded notification retries and isolated cursor recovery. [Phase 4 closed locally](event-grid.md#filters-and-dead-letters): batched type and subject filters, bounded recovery during delivery and atomic dead letters in Blob Storage. [Phase 5 closed locally](event-grid.md#explore-in-the-portal): portal explorer. [Phase 6](v1.1.md): three SDKs, restart, concurrency, resource measurements and regressions. |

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
