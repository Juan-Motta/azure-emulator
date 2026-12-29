# Service Bus: local queues, topics and subscriptions

See the [v0.6 validation results](v0.6.md) for tested SDK versions, recovery and local performance.

Service Bus persists entities and messages in `servicebus.sqlite` under `--data-dir`.
The first start provisions `orders`. This is a local emulator, not a production broker.
For [independent SDK checks](compatibility.md#service-bus-phase-5), run `python3 -B tests/compatibility.py --service service-bus` from `backend/` after installing the SDKs. The runner assigns a fresh port per language.

For manual use, from `backend/` with TCP port 5672 free:

```sh
cargo run --locked -- start --port 0 --service-bus-port 5672
```

Blob still starts on an available port. Service Bus is off unless requested with a port or a nonempty [Service Bus fixture](testing.md#service-bus-fixtures).
The AMQP listener binds to IPv4 loopback only. Use this development connection string:

```text
Endpoint=sb://localhost;SharedAccessKeyName=RootManageSharedAccessKey;SharedAccessKey=SAS_KEY_VALUE;UseDevelopmentEmulator=true;
```

The Python example uses `sb://127.0.0.1` to avoid IPv6 resolution.
The .NET probe checks both localhost and the printed IPv4 endpoint. To test a
custom port, start with `--service-bus-port 15672` and run
`dotnet run --file tests/service_bus/client.cs -- 15672` instead.
The public test key is not a secret. Traffic is unencrypted. Never send real credentials or expose this listener.

## Start with messages

Use the [sample fixture](../examples/service-bus-fixtures.json) instead of provisioning entities through the management listener. Run from `backend/`:

```sh
cargo run --locked -- start --ephemeral --fixtures examples/service-bus-fixtures.json --output json
```

Pass the printed `serviceBus` URL (including the assigned port) to a local SDK client. For example, with the Python SDK installed and `endpoint` set to that URL:

```python
from azure.servicebus import ServiceBusClient

connection = (f"Endpoint={endpoint};SharedAccessKeyName=RootManageSharedAccessKey;"
              "SharedAccessKey=SAS_KEY_VALUE;UseDevelopmentEmulator=true;")
with ServiceBusClient.from_connection_string(connection, retry_total=0) as client:
    with client.get_subscription_receiver("events", "billing") as receiver:
        [message] = receiver.receive_messages(max_message_count=1, max_wait_time=5)
        assert str(message) == "order-created"
        receiver.complete_message(message)
```

The independent `audit` subscription still has its copy. Stop and restart the command to restore the original messages.

## Manage queues

Start the optional management listener alongside AMQP from `backend/`:

```sh
cargo run --locked -- start --port 0 --service-bus-port 5672 --service-bus-admin-port 5300
```

Use `Endpoint=sb://localhost:5300;SharedAccessKeyName=RootManageSharedAccessKey;SharedAccessKey=SAS_KEY_VALUE;UseDevelopmentEmulator=true;`
with .NET `ServiceBusAdministrationClient`. The management SDK speaks HTTP,
not AMQP. The separate port is off by default. From a fresh data directory,
`dotnet run --file tests/service_bus/admin.cs` creates, reads, lists and
deletes a test queue. To keep it, append `-- 5300 create`; to clean it up later
append `-- 5300 delete`. Use the AMQP connection string above to send messages.

- Queue names are case-insensitive. This subset accepts 1–260 ASCII letters,
  digits, dots, dashes and underscores, starting and ending with a letter or digit.
- Default queue settings only. Basic Atom listing supports `$skip` and
  `$top` (1–100). Updates, runtime metrics and filters are not implemented.
- A missing queue is not created on send. Deleting a queue permanently deletes
  its messages. Recreating the name gives a new identity; old links cannot send
  to it or receive from it. The broker detaches those links with `amqp:not-found`.
  Python 7.15 may report a sender detach as `ServiceBusConnectionError`
  with `amqp:unknown-error`; open a fresh link after recreation. A deleted `orders` is not automatically recreated on restart.

## Topics and subscriptions

With the management and AMQP listeners above running on ports 5300 and 5672,
use a fresh data directory and run from `backend/`:

```sh
dotnet run --file tests/service_bus/admin.cs -- 5300 topics
```

This creates the `events` topic and its `audit` and `billing` subscriptions.
The .NET check completes only the audit copy of `event-1`. To consume the
remaining copy with a connected Python `ServiceBusClient`:

```python
with client.get_subscription_receiver("events", "billing") as receiver:
    [message] = receiver.receive_messages(max_message_count=1, max_wait_time=5)
    assert message.message_id == "event-1"
    receiver.complete_message(message)
```

Publish using `client.get_topic_sender("events")` in Python, or
`client.createSender("events")` in JavaScript. Receive from the subscription,
not the topic. The AMQP address is `events/Subscriptions/billing`. Use
`dotnet run --file tests/service_bus/admin.cs -- 5300 delete-topics` to
delete the test entities and their messages.

- The [default subscription rule](https://learn.microsoft.com/en-us/azure/service-bus-messaging/service-bus-queues-topics-subscriptions)
  delivers a copy to each current subscription. With no subscriptions the send
  succeeds and nothing is retained. New subscriptions do not replay old sends.
- Each subscription has its own backlog, locks, delivery counts and DLQ.
  Receivers on the same subscription compete for messages.
- Queue and topic names share a case-insensitive namespace. Subscription names
  follow the same local character rules with a 50-character limit per topic.
- The .NET administration client can create, get, list and delete topics and
  subscriptions. Deleting a topic also deletes its subscriptions. Only default
  settings and the match-all rule are supported, not SQL or correlation filters,
  custom actions or forwarding.

### Upgrading an existing topic database

Administration accepts exactly `{topic}/Subscriptions/{name}` for a subscription.
Trailing slashes and extra segments return HTTP 400. AMQP still supports
`/$DeadLetterQueue` and `/$management` on the appropriate links.

On first start, SQLite schema v4 quarantines malformed subscriptions created
by earlier builds. They no longer appear in lists or receive new publications.
Their existing messages remain on disk, even after deleting the original topic.
To inspect affected rows, stop the broker and run this read-only query on
`servicebus.sqlite`:

```sql
SELECT id, name, (SELECT count(*) FROM messages WHERE queue = q.id) AS copies
FROM queues AS q WHERE quarantined = 1;
```

## Message lifecycle

Use PeekLock to complete, renew, abandon or dead-letter one message at a time.
No extra HTTP listener is needed for renewal. The limits below are fixed; the
administration endpoint does not configure them.

| Action | Local result |
| --- | --- |
| Receive | A 60-second lock protects the message. Each redelivery gets a new token. |
| Renew | A valid token extends the deadline to 60 seconds from now. A stale token cannot change a later delivery. |
| Complete | Removes the locked message. ReceiveAndDelete instead consumes on dispatch. |
| Abandon or lock expiry | Releases the message and increments its unsuccessful delivery count. The tenth failure of a still-live message moves it to the DLQ with reason `MaxDeliveryCountExceeded`. |
| Explicit dead-letter | Moves the message immediately, preserving its payload, reason and description. |
| Per-message TTL | Expired, unlocked messages are discarded on the next normal receive. A valid lock can still complete after TTL. On abandon or lock expiry, expired TTL takes precedence even at the tenth failure. |

The AMQP delivery count starts at zero. Python and JavaScript expose zero on
the first delivery; .NET exposes one. Closing a receiver, losing the connection or restarting the emulator
does not abandon the message. An unconfirmed delivery remains unavailable
until its original or renewed deadline. Other ready messages can still be
processed. Use explicit abandon for immediate redelivery.

Use the SDK's dead-letter subqueue option on the original queue, not a new
queue. For example, with a connected Python client:

```python
from azure.servicebus import ServiceBusSubQueue

with client.get_queue_receiver("orders", sub_queue=ServiceBusSubQueue.DEAD_LETTER) as dlq:
    for message in dlq.receive_messages(max_message_count=1, max_wait_time=3):
        print(message.dead_letter_reason, message.dead_letter_error_description)
        dlq.complete_message(message)
```

JavaScript uses `{ subQueueType: "deadLetter" }`; .NET uses
`ServiceBusReceiverOptions { SubQueue = SubQueue.DeadLetter }`. The DLQ
survives restarts, ignores TTL and does not accept direct sends or recursive
dead-lettering. Deleting the parent queue also deletes its DLQ.

## Reproduce the checks

Use a fresh process and run the clients sequentially from `backend/`. Each must reject
a wrong key, send a single message to `orders`, receive the expected body and complete it.
Each also checks ReceiveAndDelete, TTL, renewal, abandon, redelivery count,
explicit dead-letter metadata and DLQ completion.
Python checks policy rejection, lock metadata on redelivery and four concurrent
consumers completing 16 distinct messages. The .NET check bounds receiver close
after an empty read to five seconds to catch missing AMQP drain responses.

| Official SDK tested | Run with the indicated dependencies available |
| --- | --- |
| Python `azure-servicebus==7.15.0` | `python tests/service_bus/client.py` |
| Node.js `@azure/service-bus@7.10.0` | `node tests/service_bus/client.cjs` |
| .NET `Azure.Messaging.ServiceBus@7.21.0` | `dotnet run --file tests/service_bus/client.cs` (.NET 10+ file-based app) |

Run `cargo test --locked service_bus` for signed-token expiry, audience, duplicate fields, deferred commit failures and queue isolation.
These tests establish only the scenarios above, not compatibility with every SDK operation.

Run `python tests/service_bus/restart.py` with the Python SDK after `cargo build`.
It starts isolated processes on ephemeral ports and kills one with an open delivery,
then checks that later messages remain available while the claim is locked.
It advances only the persisted deadline in the stopped, disposable database
and verifies one redelivery with a fresh token and no completed messages.

For the three-language restart scenario, free port 5672 and run:

```sh
cargo build --locked
python tests/service_bus/restart.py --interop
# Optional real-time check (about 65 seconds plus setup)
python tests/service_bus/restart.py --expiry
```

Use the SDK versions above. The script starts and stops its own servers, uses a
temporary data directory and chooses a free HTTP management port. Set `AZEMU_BIN`
to test another build. Do not start an additional broker on the same directory.

## Phase 5 explorer

Run `cargo run --locked -- start --portal --service-bus-port 5672` from `backend/`. Open the fourth URL and follow the [walkthrough](../../frontend/README.md#try-service-bus). No administration port is required.

The portal reads the same persisted messages as the SDKs. Peek includes locked messages without acquiring or renewing locks, settling deliveries or advancing delivery counts. Refresh manually. The portal does not receive, replay or purge messages. Deleting an entity **does** remove its messages. See the [portal contract](portal-http.md#service-bus).

### Phase 5 checks

Phase 5 is closed locally. A message past its TTL remains visible only while its lock is valid. Peek compares both deadlines against the same instant, even if the broker has not yet cleared an elapsed lock. The expiry worker still owns settlement.

Startup adds `message_peek(queue, dead, id)` once to new and existing databases. This costs disk space and an initial index build, but lets SQLite page through locked and unlocked messages in sequence order without a temporary sort. AMQP keeps its existing ready-message index.

- Local debug build, 100,000 messages, median of 15 loopback GETs for the first 25 after warm-up: 36.98 ms before, 1.59 ms after, 1.68 ms after reopening. The last page and row count survived both restarts. These are local observations, not performance guarantees.
- Rust regressions cover pagination, expiry with live and elapsed locks, and DLQ reads. Chromium exercised queues, topics and subscriptions. A Python SDK probe received a portal message, renewed its lock, dead-lettered it and completed it from the DLQ while the portal inspected each state.

## Phase 4 checks

Phase 4 is closed for default subscriptions. Upgrade checks preserved four
legacy copies, rejected malformed GET, PUT and DELETE requests and verified
that only the valid subscription received new events. Run
`cargo test --locked subscription_` for path, SAS and migration regressions.

`restart.py --interop` runs the topic scenario in a temporary directory.
.NET provisions and publishes before restart. JavaScript dead-letters the
billing copy and publishes another event. Python drains that DLQ, publishes
and checks that abandoning an audit copy does not increment the billing count.
The Rust tests exercise failed commit rollback, deletion of active subscriptions
and SAS scope. Two concurrent publishers also delivered eight messages to
both subscriptions in the same order in a local restart probe.

## Closure evidence

### Phase 3

The local lifecycle subset is closed. Release checks covered all three SDKs,
concurrent consumers and restart interoperability. A transient SQLite failure
during expiry was retried without reconnecting a receiver or restarting the
broker. The message became available once, with a fresh token and count 1.
An expired message abandoned on its tenth delivery did not enter the DLQ.

- The three SDK clients passed sequentially against one debug build. The
  restart check recovered a dead letter after ten abandonments.
- The real-time check renewed after five seconds and closed the owner. A waiting consumer received
  the same sequence number with a fresh token and one failed delivery after
  the extended deadline, not at the original deadline.
- Migration from phase 2 preserved queued and interrupted deliveries. A Python
  probe also verified completion after TTL under a valid lock and rejected
  stale renewal with `MessageLockLostError`.

### Phase 2

- A deferred SQLite constraint forced commit failure after `RETURNING` in both
  receive modes. Neither exposed the message, and the original row stayed unlocked.
- Deleting a queue interrupted a waiting Python receiver with
  `MessagingEntityNotFoundError`. The interop check also exercises idle links,
  recreation under the same name and delivery through a fresh link.
- Local release comparison against `f3fb4c2`: 1,000 sequential Node.js sends of
  1 KiB to `orders` per run. With 24 Python receivers waiting on another queue,
  median time fell from 857 to 413 ms (three runs). Without them it went from
  426 to 410 ms (two runs before and two after). Both databases held 7,000
  unlocked messages and passed `PRAGMA integrity_check`. These are local
  observations, not throughput guarantees.

- A forced stop after 20 sends left one unconfirmed delivery and 18 queued
  messages. They returned in order; the completed message stayed deleted.
- .NET created a queue and sent text, Node.js sent binary data with a custom
  property, and Python received both after restart. Deleting the queue did not
  affect a message in `orders`.
- All three clients passed sequentially against one release process. The .NET
  check also passed with the custom port above.
- A separate 62-second wait before receiving reproduced an expired lock on the
  baseline. After the fix, the first delivery had over 59 seconds left and
  completed successfully. The permanent Python check crosses timestamp
  boundaries instead of waiting a full minute.
- The receiver can return unused link credit on drain. This does not implement
  a general purpose AMQP flow engine. Producer credit is replenished every eight transfers.

## Protocol boundaries

- SASL negotiates ANONYMOUS or MSSBCBS. Neither grants queue access. A CBS
  put-token must carry a valid, current local SAS. The tested .NET client signs the
  namespace and omits the port from CBS fields. Python and JavaScript sign
  the queue. Explicit ports must match the listener; a queue scope without a
  port means 5672. The original encoded resource is used for signature checks.
- The existing Tokio runtime handles TCP. The fe2o3 AMQP types and serde_amqp
  encode the protocol. The high-level sender generates four-byte tags; this probe
  needs control over the 16-byte delivery tag, so it uses typed frames instead.
- One active broker per data directory. One pending
  PeekLock message per session. Single-frame messages only (128 KiB encoded input limit).
  Each PeekLock delivery gets a fresh lock token and a 60-second lock. Complete
  settles the delivery. After the lock expires, redelivery preserves the original sequence number
  and enqueue time. ReceiveAndDelete consumes on
  dispatch without waiting for Complete: a failed transfer can lose the message.
  Restart preserves outstanding deadlines and retains queued messages.
- Use short exchanges on port 5672. No idle heartbeat service, batch renewal, deferral, property changes on abandon, batches,
  retries, ARM provisioning or TLS. Some unsupported operations
  can close the connection rather than return Azure errors. Messages are stored
  in plaintext. There is no quota or background TTL sweep; use synthetic data.

Contract references: [AMQP operations](https://learn.microsoft.com/en-us/azure/service-bus-messaging/service-bus-amqp-request-response),
[message expiration](https://learn.microsoft.com/en-us/azure/service-bus-messaging/message-expiration)
and [dead-letter queues](https://learn.microsoft.com/en-us/azure/service-bus-messaging/service-bus-dead-letter-queues).
