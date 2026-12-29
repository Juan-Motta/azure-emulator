# Queue Storage · v0.2 (closed locally)

From backend, run both services:

```sh
cargo run --locked -- start --queue-port 10001
```

The first URL is Blob, the second is Queue. Omit the flag to run only Blob. Use port 0 on either option for an available port. Both bind to IPv4 loopback. Use only test data: the development key is public.

## Try a message

With the default ports and `azure-storage-queue==12.18.2` installed:

```python
from azure.storage.queue import QueueClient

connection = "DefaultEndpointsProtocol=http;AccountName=devstoreaccount1;AccountKey=Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==;QueueEndpoint=http://127.0.0.1:10001/devstoreaccount1;"
with QueueClient.from_connection_string(connection, "jobs") as queue:
    queue.create_queue()
    queue.send_message("build report")
    print(queue.peek_messages()[0].content)
    message = next(iter(queue.receive_messages()))
    print(message.dequeue_count)
    updated = queue.update_message(message, content="finished", visibility_timeout=0)
    queue.delete_message(updated)  # The previous receipt is now stale.
```

For custom ports, replace BlobEndpoint in the [explicit connection string](../README.md#start-blob-storage) with `QueueEndpoint=http://127.0.0.1:PORT/devstoreaccount1;`. The [SDK check](../tests/queue_sdk.py) uses this form and restarts before reading.

## Supported contract

All paths below follow the account prefix `/devstoreaccount1`. Requests use Shared Key.

| Operation | Behavior |
| --- | --- |
| GET ?comp=list | [List queues](https://learn.microsoft.com/rest/api/storageservices/list-queues1) by name. Optional prefix, maxresults (up to 5,000 per page) and marker. Pass NextMarker unchanged until empty. |
| PUT /jobs | Create (201), or keep an existing queue (204). |
| DELETE /jobs | Remove the queue and its messages immediately (204). |
| POST /jobs/messages | [Send](https://learn.microsoft.com/rest/api/storageservices/put-message) XML (201). 64 KiB of UTF-8 message text, 5 seconds to read. TTL 1–604800 seconds (default seven days); initial delay 0 to TTL minus one. |
| GET /jobs/messages?peekonly=true | Peek without hiding a message, changing its receipt or incrementing its count. |
| GET /jobs/messages | [Receive](https://learn.microsoft.com/rest/api/storageservices/get-messages) and hide for visibilitytimeout seconds (1–604800, default 30). Both reads accept numofmessages 1–32, default 1. |
| PUT /jobs/messages/{id}?popreceipt={receipt}&visibilitytimeout=0 | [Update](https://learn.microsoft.com/rest/api/storageservices/update-message) the visibility delay (0–604800 seconds, not past expiry) and optionally replace the text. No body keeps the text. A 204 response includes x-ms-popreceipt and x-ms-time-next-visible. |
| DELETE /jobs/messages | [Clear](https://learn.microsoft.com/rest/api/storageservices/clear-messages) all messages, **including invisible ones**, without deleting the queue (204). |
| DELETE /jobs/messages/{id}?popreceipt={receipt} | Delete with the current receipt (204). A successful update or later delivery replaces the receipt. A stale receipt returns 400; a missing message returns 404. |

**Delete and recreate:** unlike [Azure Queue Storage](https://learn.microsoft.com/rest/api/storageservices/delete-queue3), local tests can reuse a queue name immediately. If a send is waiting for its body when the queue is deleted, it cannot insert into a replacement with the same name. The old send returns 404 QueueNotFound. Repeating PUT on an existing queue is safe and does not invalidate pending sends.

A receive is not an acknowledgement. If a worker stops before deleting, the message can return. Make processing safe to repeat. Messages are selected by next visibility then insertion order, not strict FIFO. An expired message is never eligible at the operation timestamp, even when its row still exists. Successful send, peek and receive operations reclaim at most 64 expired rows from that queue. Idle queues may retain expired rows until used or cleared.

Both send and update count UTF-8 bytes **after XML unescaping**, including Base64 text if the client encodes the message. The XML wrapper is not charged against the 65,536-byte message limit. A larger message returns [400 MessageTooLarge](https://learn.microsoft.com/rest/api/storageservices/queue-service-error-codes). A separate local 385 KiB request cap allows for XML escapes while bounding memory; larger bodies return 413 and close the connection.

To inspect the same queues visually, start with `--portal` and open the fourth printed URL. [Queue explorer walkthrough](../../frontend/README.md#try-queue-storage). Opening a queue uses Peek; receiving is explicit.

Not implemented: metadata, infinite TTL, SAS or Entra ID. Do not assume full Azure parity.

**HTTP connection reuse:** when Queue rejects a request before reading its body (for example, a send to a missing queue), or stops reading because of a size or time limit, it sends `Connection: close`. The client can reconnect for the next request. A fully read request does not force a disconnect, even if the XML is rejected.

## Reproduce

```sh
cargo build --locked
python3 -B tests/queue_rest.py -v
# In a Python virtual environment:
python3 -m pip install azure-storage-queue==12.18.2
python3 -B tests/queue_sdk.py
# With Node.js and npm:
npm install --no-save --package-lock=false @azure/storage-queue@12.32.0
node tests/queue.cjs
# With a file-based C# SDK (tested with .NET SDK 11.0.101):
dotnet run --file tests/queue.cs
```

The HTTP checks cover receipt rotation, two competing consumers, expiry, visibility delay, cascade deletion and rejected operations. All scripts use temporary directories and ephemeral ports. The Python, JavaScript and .NET checks exercise paginated listing, send, receive, update, peek, deletion with the new receipt, clear and queue deletion. Python also checks restart. NuGet restores Azure.Storage.Queues 12.28.2 on first run.

## Closure evidence

The documented Queue subset passed 17 signed HTTP tests and the three SDK workflows above. The HTTP suite covers reconnection after an early 404, reuse after a fully read body, sends paused across recreation and duplicate creates, expired rows beyond the cleanup batch, isolation between queues, exact-size sends and escaped updates, and rejection without changing the existing receipt or data. A separate Python SDK check verified a 65,536-byte send and peek.

Run `python3 -B tests/queue_bench.py` after building. To compare another build, set `AZEMU_BIN` to its executable path. The probe seeds a separate queue with 256-byte payloads, then issues two deletes for a missing message and 15 peeks against an empty queue. Fixture creation and startup are excluded.

| Other queue | First peek before (c6fe08b) | First peek after (two runs) |
| --- | ---: | ---: |
| Empty | 0.55 ms | 0.48–0.52 ms |
| 20,000 live | 0.77 ms | 0.56 ms |
| 20,000 expired | 108.79 ms | 0.52–0.54 ms |

Previously, each failed delete rolled back a global purge and repeated the work (106.40 and 104.52 ms with expired rows). After the fix the same requests took 1.06 and 0.49 ms in the final run. These are local debug measurements, not throughput guarantees. The regression checks row counts instead of machine-dependent time thresholds.

### Known limit: expired rows in the same queue

The same probe also measures 15 peeks with one live message behind an expired backlog **in the queue being read**. Local debug medians after the recreation fix were 0.40 ms with no backlog, 7.06 ms with 20,000 expired rows and 28.23 ms with 100,000. With 20,000 expired rows in a different queue the first peek took 0.61 ms.

The 64-row cap bounds deletions, not how many rows the visibility query examines before finding a live message. Large bursts of expirations can therefore slow reads while the backlog drains. The emulator keeps the simple indexed query and does not run a background cleaner.
