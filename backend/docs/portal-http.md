# Portal HTTP transport

From `backend/`, run `cargo run --locked -- start --portal`. Open the **fourth URL** printed.
The first three are Blob, Queue and Table account endpoints. Without `--portal`, the original service flags and output are unchanged.

| Listener | Flag | Default with portal |
| --- | --- | --- |
| Blob | `--port` | 10000 |
| Queue | `--queue-port` | 10001 |
| Table | `--table-port` | 10002 |
| Portal | `--portal-port` (requires `--portal`) | 8080 |
| Service Bus | `--service-bus-port` | Disabled |
| Event Grid | `--event-grid-port` (requires TLS certificate and key) | Disabled |
| Cosmos DB | `--cosmos-port` (requires TLS certificate and key) | Disabled |

Use `0` on any flag to select a free port. All listeners bind to IPv4 loopback.
Rebuild after editing frontend assets: the binary embeds the index, stylesheet and JavaScript modules.

## Same-origin adapter

Send `X-Azemu-Portal: 1` on every API request. Use the printed host and port exactly.
The listener rejects foreign origins and does not grant CORS access. These browser protections
do not authenticate local processes. The development key is public; use synthetic data only.

- `GET /api/config` returns JSON with `account`, `key`, `blob`, `queue` and `table`. The URLs include the account.
- `GET /api/blob/?comp=list` lists containers. `GET /api/queue/?comp=list` lists queues.
  Append resource paths after the service prefix, without the account. The adapter preserves
  the query, signs the request and calls the original service handler in process.
  It allows GET, HEAD, PUT and DELETE for Blob and Queue, plus POST for Queue.
- Blob bytes are returned unchanged. Read stored Content-Encoding, Content-Disposition and
  Cache-Control from `X-Azemu-Content-Encoding`, `X-Azemu-Content-Disposition` and
  `X-Azemu-Cache-Control` respectively. Browser responses use `Cache-Control: no-store`.
  To set the stored cache policy, use `x-ms-blob-cache-control`, not the browser cache header.

## Queue messages

Use `/api/queue/{name}/messages` for these operations:

- **Peek** with `GET ?peekonly=true`. A plain GET **receives** messages and temporarily hides them.
- **Send** with POST and a QueueMessage XML body. DELETE on this collection clears the entire queue.
- **Update** with PUT on `/{messageId}?popreceipt={receipt}&visibilitytimeout={seconds}` appended
  to the collection path. Replace the previous receipt with the returned `x-ms-popreceipt`.
- **Delete one** with DELETE on `/{messageId}?popreceipt={receipt}` using the latest receipt.

### Queue identity on the portal listener

Queue deletion and clearing require `X-Azemu-Queue-Generation`. Use the opaque `Generation` attribute on the selected `Queue` in the list response for deletion, or the `X-Azemu-Queue-Generation` response header from Peek for clearing (even an empty result). Keep the token from the displayed view; never fetch a new one while confirming.

A missing token returns 400, an absent queue returns 404 and a replacement returns 412 `QueueGenerationMismatch`. Refresh and confirm again. This guard detects recreation, not new messages in the same queue. It is private to the portal: signed SDK calls do not need or receive this token.

## Tables and entities

The `/api/table/` adapter signs requests with SharedKeyLite and preserves the encoded
OData path and query. Only GET, POST, PUT and DELETE are allowed.

- **Tables:** GET `/api/table/Tables` returns `TableName` and an opaque `AzemuGeneration`
  string per table. POST a JSON object with `TableName` to create one.
  DELETE `/api/table/Tables('Orders')` requires `X-Azemu-Table-Generation` from the displayed
  row. A missing token returns 400. A removed or recreated table returns 412
  `TableGenerationMismatch`. Refresh and confirm again. New rows in the same table do not
  change this token.
- **Entities:** GET `/api/table/Orders` lists rows. Successful list and point reads return
  `X-Azemu-Table-Generation`. Send this header on POST to insert into the displayed table.
  Missing generations return 400; stale ones after recreation return 412. Duplicate keys
  return 409. GET `/api/table/Orders(PartitionKey='a',RowKey='1')` reads one row.
  PUT replaces it and DELETE removes it. Both require the displayed row's exact
  `ETag` in `If-Match`. Missing or wildcard conditions return 400; stale tags return 412.

Portal entity pages stop at 32 rows or 4 MiB of JSON, whichever comes first. Pass both
continuation headers back as query parameters, even when a page has fewer than 32 rows.
The SDK listener keeps its existing row limit without this portal byte limit.

Entity reads annotate implicit floating-point properties as `Edm.Double` so JavaScript does not reinterpret `3.0` as Int32 during an unrelated edit.

These extra checks and the generation field are portal-only. The signed Table listener
keeps its existing SDK contract.

## Service Bus

With `--service-bus-port`, `GET /api/config` includes `servicebus` (the bound `sb://` address, not a credential). Otherwise the field is absent and the guarded route returns 404. This is a private same-origin portal API, not an Azure HTTP endpoint.

Use `/api/servicebus?kind=queue` or `?kind=topic`. URL-encode names. All requests require `X-Azemu-Portal: 1`.

- GET lists resources. Add `name` for a queue's messages or a topic's subscriptions. Add `subscription` to a named topic to inspect that subscription. Use `dlq=1` for dead letters. Pages contain `items`, the selected resource's `id` and `next` (pass as `marker` until null). Each page has at most 25 entries.
- PUT creates a named resource (201). For a subscription, include the topic's `id`.
- POST sends a raw UTF-8 body (up to 64 KiB) to a named queue or topic. DELETE removes the named resource, including its messages and any subscriptions. Both require the selected resource's `id` and return 204 on success. Treat IDs as opaque strings. A stale generation returns 412; refresh before retrying.

## Cosmos DB for NoSQL

Add `--portal` to the [Cosmos Gateway startup command](cosmos.md). When both listeners
are enabled, `GET /api/config` includes `cosmos`, the actual HTTPS endpoint, without
the Cosmos key. Otherwise the field is absent and the portal returns 404 for
`/api/cosmos/` requests. The browser stays on the same portal origin. The adapter
signs requests in process and passes them to the Gateway, not to a network proxy.

- Prefix the Gateway path with `/api/cosmos`, e.g. `GET /api/cosmos/dbs` or
  `POST /api/cosmos/dbs/Store/colls/Orders/docs`. Only GET, POST, PUT and DELETE
  are available. Encode each ID separately and send no URL query string.
- When creating a container or document, send one `X-Azemu-Parent-Rid` header
  with the top-level `_rid` from the original container listing or document
  query, respectively. This also applies to document upserts. Missing, empty
  or duplicate headers return 400. If the parent was recreated, the write
  returns 412 without modifying the replacement. Refresh and inspect the new
  parent before retrying. Database creation, SQL queries and direct Gateway
  clients do not need this portal-only header.
- For point operations, send the typed `x-ms-documentdb-partitionkey` array.
  Use the displayed ETag in `If-Match` when replacing or deleting a resource.
  A stale ETag returns 412; refresh before retrying.
- To browse documents, [POST a query](cosmos.md#phase-4--basic-sql-queries)
  rather than GET the collection. Replay `x-ms-continuation` unchanged with the
  same query and partition scope for the next page.

## Event Grid

With `--event-grid-port`, the portal config includes `eventgrid` (HTTPS base URL).
Otherwise the field is absent and the guarded route returns 404. Use
`X-Azemu-Portal: 1` on the portal listener. These private routes do not require
a topic key; the public HTTPS publishing endpoint still does.

| Request | Result |
| --- | --- |
| `GET /api/eventgrid` | Topics by name, with their schema. |
| `GET /api/eventgrid?topic=orders` | Event summaries by descending sequence, without payloads. |
| `GET /api/eventgrid?topic=orders&sequence=42` | Stored JSON object, scoped to the topic. |
| `GET /api/eventgrid?topic=orders&subscriptions=1` | Filters, last processed cursor, webhook origin and optional dead-letter container. |
| `POST /api/eventgrid?topic=orders` | A JSON array in the [topic's media type](event-grid.md#local-contract). HTTP 200 after commit. |

History summaries show at most 128 Unicode characters of each ID, type,
subject and time, followed by `…` when shortened. Use the full sequence to
retrieve the stored JSON, never a preview as an identifier.

Lists return up to 25 `items`. Pass the non-null `next` value as `marker` for
the next page. Sequences and cursors are strings. A cursor includes filtered
events, not just successful deliveries. Inspect dead letters with the existing
Blob explorer under `<topic>/<subscription>/`.
