# Azemu storage explorer

[Portal v0.2 validation and limitations](../backend/docs/v0.2.md) · [Keyboard navigation](#keyboard-navigation) · [Portal design rules](design.md)

From the repository root, run:

```sh
cd backend
cargo run --locked -- start --portal
```

Open **http://127.0.0.1:8080** or the portal URL printed by the CLI. The portal needs no Node server, frontend build, internet connection or Azure account. Without `--portal`, no UI listener starts. To avoid conflicts and use disposable state, run:

```sh
cargo run --locked -- start --portal --ephemeral
```

In [ephemeral mode](../backend/docs/testing.md), use the fourth printed URL instead of port 8080. Stop with Ctrl+C to discard the server data.

## Language and appearance

The globe selects **English** or **Español**. The portal initially follows the browser language (Spanish or English fallback). Switching languages updates the current view in place. Unapplied filters and SQL drafts stay in their fields, without being submitted or saved as preferences. The theme menu switches immediately between **System** (default), **Light** and **Dark**. Preferences are stored in the browser for the current portal origin, not in emulator data. A different port has its own settings.

Listings show placeholder rows after 180 ms. The portal follows the system reduced-motion preference for transitions and loading effects. Service data, SQL, property names and protocol codes stay unchanged in both languages.

## Try Event Grid

Add `--portal` to the [Event Grid startup example](../backend/docs/event-grid.md#publish-an-event). **Event Grid** appears only when enabled. Configure topics, subscriptions and filters at startup, not in the portal.

1. Open a topic and choose **Publish events**. Paste a JSON array matching the displayed schema, even for a single event. Publication persists the batch; it does not confirm webhook delivery.
2. Open an event to inspect or copy its stored JSON (formatting whitespace may change). Newest events appear first. The grid abbreviates long values. Use the sequence to distinguish repeated IDs or identical previews. Opening or copying an event always uses the full stored JSON.
3. Choose **Subscriptions** and open a subscription to inspect its endpoint origin, filter and last processed sequence. If configured, **Dead letters** opens its folder in Blob Storage.

## Try Service Bus

From `backend/`, run `cargo run --locked -- start --portal --service-bus-port 5672`. Open the fourth URL. **Service Bus** appears only when its listener is enabled. It is separate from **Queue Storage**.

1. Open **Service Bus → Queues** and select `orders` (created on first start) or create a queue. Choose **Send message** and enter up to 64 KiB of UTF-8 text.
2. Open a message to inspect its body, sequence and delivery details. Use **Dead-letter messages** to inspect failures and **Active messages** to return. Refresh to see SDK activity. Neither view consumes messages.
3. In **Topics**, create a topic, open it and create a subscription **before** publishing. Send from the topic and open the subscription to inspect its copy. Each subscription has its own dead-letter view.

Deleting a topic also deletes its subscriptions and their messages. Use synthetic data only.

## Try Cosmos DB for NoSQL

Follow the [Cosmos TLS setup](../backend/docs/cosmos.md#start) from `backend/`. Add `--portal` to the start command:

```sh
cargo run --locked -- start --portal --cosmos-port 8081 --tls-cert "$tls/server.pem" \
  --tls-key "$tls/server.key" --data-dir "$tls/state"
```

**Cosmos DB** appears only with an enabled Cosmos endpoint. The browser uses the same local portal as Storage. It does not need the Cosmos account key or a certificate installation.

1. Choose **Cosmos DB** → **Create database**, enter `Store` and open it. Choose **Create container**, enter `Orders` and use `/tenant` as the partition key path.
2. Open `Orders`, choose **New document** and enter `{"id":"order-1","tenant":"north","total":42}`. Click **Create**. Open the document ID to edit its JSON. **Save** replaces the document, not just the fields you changed.
3. Try `SELECT c.id, c.total FROM c WHERE c.total >= 10` in **SQL query** and choose **Run query**. Open a result to inspect or copy its JSON. Custom queries are read-only. **Reset** returns to the editable grid. Use **Previous** and **Next** for pages of up to 25 items. A filtered page may be empty: if **Next** is enabled, more documents remain to be checked. SQL and continuation state stay in browser history, not in the URL.
4. Check the partition key before confirming deletion: the same ID can exist in different partitions. Deleting a database or container also removes its contents. If another client replaces a resource, a stale edit or deletion returns 412. Cancel and refresh before retrying.

If another client deletes and recreates the database or container while a creation form is open, **Create** returns 412 instead of writing to the replacement. Copy any draft you need, cancel and refresh before trying again.

Document IDs and partition keys cannot change on edit. Nested paths such as `/team/key` are supported. A missing key differs from an explicit `null`. Use strings for large integer values. The editor rejects writes outside the JavaScript safe integer range. Browsers with JSON source access and `JSON.rawJSON` preserve large integers from the Gateway for display and copying; older browsers report an error instead of rounding them. The grid copies compact JSON. Opening a result or editor indents only small values (up to 4,096 compact characters). Saves omit formatting whitespace. Standalone dot segments are not addressable. See [supported SQL](../backend/docs/cosmos.md#phase-4--basic-sql-queries) for query limits.

## Try Blob Storage

1. Select **Create container** and enter `demo-files`. Open it from the table or navigation tree.
2. Select **Upload** or drop one file into the container. Enter an optional folder such as `reports/2026`. Overwrites require explicit opt-in. The local BlockBlob limit is 8 MiB per file.
3. Open a folder, or type a case-sensitive name prefix and press Enter. Use Refresh to see changes made by an SDK. The URL remembers the container, folder, filter and continuation marker.
4. Open a file to inspect its properties and ETag, preview it, download it or copy the direct Blob URL. The URL is not a public download link: external requests still require Shared Key. Delete actions require confirmation. Deleting a container removes its contents.
5. Open **Connections** to copy actual endpoints and the development connection string. Paste it into the `AZURE_STORAGE_CONNECTION_STRING` environment variable for the SDK examples.

The browser groups slash prefixes on each 50-entry page, not across the entire account. A folder can therefore appear on successive pages. Use the prefix filter to narrow a large listing. Standalone dot path segments cannot be addressed safely through browser URLs. The portal shows stored HTTP properties, not custom user metadata. Previews support text and JSON up to 256 KiB and PNG, JPEG, GIF and WebP up to 2 MiB. Encoded data is download-only.

## Try Queue Storage

1. Select **Queue Storage**, then **Create queue**. Enter `jobs` and open it. Use the prefix filter or the page controls to find a queue in a long list (50 names per page).
2. Select **Send message**. Enter text or JSON such as `{"job":"report","id":42}`. The limit is 64 KiB of UTF-8 text. The default lifetime is seven days. Initial delay must be shorter than the lifetime. The portal does not apply Base64 encoding.
3. **Refresh** or open a message to inspect the text, ID, insertion time, expiration and dequeue count. These are read-only peeks at up to 32 visible messages, not a total count. No polling runs. An empty view may mean messages are hidden or delayed.
4. **Receive** and confirm the visibility timeout to receive the next available message, not a particular row. This increments its dequeue count and hides it from other consumers for 30 seconds by default.
5. In the received-message panel, edit the text or change visibility. **Update message** replaces the receipt; the panel keeps the latest one. Set the timeout to zero to release the message immediately. **Delete message** requires confirmation. Another consumer can invalidate the receipt. The portal reports the conflict instead of receiving a different message automatically.

Closing the panel discards its receipt, not the message. Wait for visibility to resume before receiving again. **Clear messages** permanently removes even hidden messages. Deleting a queue also removes the queue itself. Both require confirmation. See [Queue limits and SDK example](../backend/docs/queue.md).

## Keyboard navigation

On narrow screens, open **Toggle navigation** to focus the active service. Press Escape to return to the menu button, or use Tab and Enter to choose a resource. Navigation moves focus to the page heading. Escape closes an idle dialog and returns focus to its opener.

## Try Table Storage

1. Select **Table Storage** → **Create table**. Enter `Orders` and open it. Search by exact table name, not prefix. Each page lists up to 50 tables.
2. Select **Add entity**. Set **PartitionKey** to `West`, **RowKey** to `001` and add a property such as `Quantity` (Int32) with value `3`. Select **Insert**.
3. Apply a partition to browse up to 32 entities per page. Large entities can fill the 4 MiB page sooner; use **Next** to continue. Enter both keys to find one entity. A row key alone targets the empty partition. **Reset** clears both filters. If the last page becomes empty, the explorer returns to the first page with the same filters. The grid shows up to eight custom columns per page. Open a row key to inspect all properties or **View JSON**.
4. Edit properties and **Save changes**. Saving replaces the entity: removing a property deletes it. Keys are read-only after insertion. If another client changes the entity, the portal rejects a stale save or deletion. Copy any draft you need before cancelling and refreshing.
5. **Delete table** removes all current rows, including new ones. If a client recreated the table under the same name, stale insert and delete requests are rejected. Refresh and inspect the replacement before trying again.

Types: String, Boolean, Int32, Int64 (decimal text to preserve precision), Double, DateTime, Guid and Binary (base64). This is a key-based explorer, not a general OData query editor. See [Table limits](../backend/docs/table.md).

## Table explorer closure

Phase 4 is closed locally for the documented subset. The Chromium regression covers stale edits, insertion after table recreation, Int64 preservation and returning to a filtered first page after deleting the last row. REST tests cover Double round trips and byte-limited pages without changing SDK pagination.

Local release comparison against `ab9e52d`: median of five Chromium first-page reads through JSON decoding, excluding rendering. Each partition contained 32 entities. Wide rows had twelve 84,000-character Base64 properties each.

| First page | Before | After |
|---|---|---|
| Small | 32 rows, 4,535 bytes, 1.2 ms | 32 rows, 4,535 bytes, 1.3 ms |
| Wide | 32 rows, 32,276,929 bytes, 83.7 ms | 4 rows, 4,034,625 bytes, 17.9 ms |

All 32 wide rows were retrieved exactly once across eight pages. The tradeoff is more requests for a full scan, not a claim that full scans became faster.

## Queue explorer closure

Phase 3 is closed locally for the documented subset. If another client deletes and recreates a queue under the same name, a previous **Clear messages** or **Delete queue** confirmation fails with 412. Cancel, refresh and inspect the replacement. Messages added to the **same** queue before clearing are still removed.

While a request is being submitted, the form, Close button and Escape are disabled until the response arrives. Closing the browser tab is not a way to cancel a server operation. Choosing **Cancel** in the message deletion confirmation returns to the editor with its unsaved text and visibility timeout intact. The draft is not saved to the server.

## Blob explorer closure

Phases 1 and 2 are closed locally for the documented subset. Blob deletion uses the ETag shown in the listing. If another client replaces the blob before confirmation, the portal reports a conflict (412). Cancel, refresh and inspect the new version before deciding whether to delete it. This protection does not apply to deleting an entire container.

The preview shows UTF-8 text without parsing or reformatting JSON. This preserves large numeric literals, whitespace and nesting without expanding indentation. Closing the panel removes its content. The Chromium regression checks stale deletion, exact preview text, downloaded bytes and cleanup via Escape and Close.

## Development

Edit the shared shell (`index.html`, `styles.css`, `app.js`, `ui.js`), HTTP helper (`api.js`) or service clients (`blob.js`, `queue.js`, `table.js`, `servicebus.js`, `eventgrid.js`, `cosmos.js`) and editors (`table-view.js`, `cosmos-view.js`) here. Rebuild and restart Rust to embed changes. No generated assets. See [architecture](../backend/docs/architecture.md#local-portal) and [HTTP contract](../backend/docs/portal-http.md).

From the repository root, with a debug build and Node 22.18+:

```sh
node --test frontend/tests/*.test.mjs
(cd backend && python3 -B tests/portal.py -q)
```

Only the optional browser regression requires Playwright and Chromium. Install them outside the repository or reuse an existing installation:

```sh
tools=$(mktemp -d)
npm install --prefix "$tools" playwright
"$tools/node_modules/.bin/playwright" install chromium
NODE_PATH="$tools/node_modules" node frontend/tests/portal.cjs
```

Set `EVENT_GRID_TLS="$tls"` to exercise Event Grid with a local test topic and the certificate files described below. The test starts a loopback webhook that rejects notifications and checks the resulting dead letters in Blob Storage. When testing both HTTPS services, use the same certificate directory.

Set `SERVICE_BUS=1` when running `node frontend/tests/portal.cjs` to exercise queue and topic lifecycles, message previews, DLQ navigation and Spanish dark mode at 320 px. It can be combined with `COSMOS_TLS`.

To include Cosmos alongside Storage, set `COSMOS_TLS` to the directory containing `server.pem` and `server.key` from the [TLS setup](../backend/docs/cosmos.md#start). From the repository root:

```sh
COSMOS_TLS="$tls" NODE_PATH="$tools/node_modules" node frontend/tests/portal.cjs
```

For an optional timing and memory sample on macOS or Linux, use the same Playwright installation and a release build:

```sh
(cd backend && cargo build --release --locked)
PORTAL_BENCH=1 AZEMU_BIN=backend/target/release/azemu NODE_PATH="$tools/node_modules" node frontend/tests/portal.cjs
```

The probe reports elapsed time from service selection through grid population, emulator RSS from `ps` and Chromium page JavaScript heap after garbage collection. It runs instead of the regression suite; there are no machine-specific pass thresholds.

The browser test starts an isolated emulator and checks the three Storage explorers, including file bytes, safe HTML display, non-consuming peeks, receipt rotation, stale receipt rejection confirmed clearing, partition paging, Int64 round trips and stale edits. Set `SHOTS` to an existing directory to retain screenshots.
