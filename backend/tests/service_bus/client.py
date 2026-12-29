"""Run against an isolated local orders queue."""
import sys
import time
from concurrent.futures import ThreadPoolExecutor
from threading import Barrier
from datetime import datetime, timezone, timedelta

from azure.servicebus import ServiceBusClient, ServiceBusMessage, ServiceBusReceiveMode, ServiceBusSubQueue
from azure.servicebus.exceptions import ServiceBusAuthenticationError, ServiceBusAuthorizationError

matrix = sys.argv[2:] == ["--matrix"]
host = f"127.0.0.1:{int(sys.argv[1])}" if matrix else "127.0.0.1"


def connect(key, policy="RootManageSharedAccessKey"):
    return ServiceBusClient.from_connection_string(
        f"Endpoint=sb://{host};SharedAccessKeyName={policy};"
        f"SharedAccessKey={key};UseDevelopmentEmulator=true;", retry_total=0
    )


try:
    with connect("wrong") as client, client.get_queue_sender("orders") as sender:
        sender.send_messages(ServiceBusMessage("invalid"))
except (ServiceBusAuthenticationError, ServiceBusAuthorizationError):
    pass
else:
    raise AssertionError("Invalid key accepted")

with connect("SAS_KEY_VALUE") as client:
    with client.get_queue_sender("orders") as sender:
        sender.send_messages(ServiceBusMessage("python"))
    with client.get_queue_receiver("orders") as receiver:
        [message] = receiver.receive_messages(max_message_count=1, max_wait_time=5)
        assert str(message) == "python"
        receiver.complete_message(message)
print("Python: invalid key rejected, send/receive/complete passed")

with connect("SAS_KEY_VALUE") as client:
    with client.get_queue_sender("orders") as sender:
        sender.send_messages(ServiceBusMessage("redeliver"))
    try:
        with connect("SAS_KEY_VALUE", "wrong") as invalid, invalid.get_queue_receiver("orders") as denied:
            denied.receive_messages(max_message_count=1, max_wait_time=2)
    except (ServiceBusAuthenticationError, ServiceBusAuthorizationError):
        pass
    else:
        raise AssertionError("Invalid policy accepted")
    with client.get_queue_receiver("orders") as receiver:
        time.sleep(1.1)  # Cross a timestamp boundary, not the full 60-second lock.
        first = datetime.now(timezone.utc)
        [pending] = receiver.receive_messages(max_message_count=1, max_wait_time=5)
        assert str(pending) == "redeliver"
        deadline, token = pending.locked_until_utc, pending.lock_token
        assert deadline.timestamp() >= first.timestamp() + 59
        receiver.abandon_message(pending)
    with client.get_queue_receiver("orders") as receiver:
        time.sleep(1.1)
        second = datetime.now(timezone.utc)
        [again] = receiver.receive_messages(max_message_count=1, max_wait_time=5)
        assert str(again) == "redeliver"
        assert again.locked_until_utc.timestamp() >= second.timestamp() + 59
        assert again.locked_until_utc > deadline
        assert again.lock_token != token
        assert again.delivery_count == pending.delivery_count + 1
        assert again.sequence_number == pending.sequence_number
        assert again.enqueued_time_utc == pending.enqueued_time_utc
        receiver.complete_message(again)
        assert not receiver.receive_messages(max_message_count=1, max_wait_time=1)
print("Python: explicit abandon returned the message")

with connect("SAS_KEY_VALUE") as client:
    with client.get_queue_sender("orders") as sender:
        sender.send_messages(ServiceBusMessage("delete"))
    with client.get_queue_receiver("orders", receive_mode=ServiceBusReceiveMode.RECEIVE_AND_DELETE) as receiver:
        [deleted] = receiver.receive_messages(max_message_count=1, max_wait_time=5)
        assert str(deleted) == "delete"
    with client.get_queue_receiver("orders") as receiver:
        assert not receiver.receive_messages(max_message_count=1, max_wait_time=1)
print("Python: ReceiveAndDelete consumes without Complete")

# Four independent connections compete for one full queue.
ready = Barrier(4, timeout=15)


def consume():
    received = []
    with connect("SAS_KEY_VALUE") as client, client.get_queue_receiver("orders") as receiver:
        ready.wait()
        for _ in range(4):
            [message] = receiver.receive_messages(max_message_count=1, max_wait_time=5)
            received.append(str(message))
            receiver.complete_message(message)
    return received


expected = {f"order-{i}" for i in range(16)}
with connect("SAS_KEY_VALUE") as client, client.get_queue_sender("orders") as sender:
    for body in expected:
        sender.send_messages(ServiceBusMessage(body))

with ThreadPoolExecutor(max_workers=4) as pool:
    tasks = [pool.submit(consume) for _ in range(4)]
    actual = [body for task in tasks for body in task.result()]
assert len(actual) == len(expected) and set(actual) == expected
print("Python: four consumers completed 16 distinct messages")


def one(receiver):
    [item] = receiver.receive_messages(max_message_count=1, max_wait_time=5)
    return item


with connect("SAS_KEY_VALUE") as client, client.get_queue_sender("orders") as sender:
    sender.send_messages(ServiceBusMessage("expired", time_to_live=timedelta(seconds=1)))
    sender.send_messages(ServiceBusMessage("live"))
    time.sleep(1.2)
    with client.get_queue_receiver("orders") as receiver:
        item = one(receiver)
        assert str(item) == "live" and item.delivery_count == 0
        before = item.locked_until_utc
        time.sleep(0.1)
        assert receiver.renew_message_lock(item) > before
        receiver.abandon_message(item)
        retry = one(receiver)
        assert str(retry) == "live" and retry.sequence_number == item.sequence_number
        assert retry.delivery_count == 1 and retry.lock_token != item.lock_token
        receiver.dead_letter_message(retry, reason="Invalid", error_description="bad data")
    with client.get_queue_receiver("orders", sub_queue=ServiceBusSubQueue.DEAD_LETTER) as dlq:
        dead = one(dlq)
        assert str(dead) == "live" and dead.dead_letter_reason == "Invalid"
        assert dead.dead_letter_error_description == "bad data"
        dlq.complete_message(dead)
print("Python: TTL, renewal, abandon, delivery count and DLQ passed")

if matrix:
    with connect("SAS_KEY_VALUE") as client:
        with client.get_topic_sender("events") as sender:
            sender.send_messages(ServiceBusMessage("created", message_id="event-1"))
        with (
            client.get_subscription_receiver("events", "billing") as billing,
            client.get_subscription_receiver("events", "audit") as audit,
            client.get_subscription_receiver("events", "billing", sub_queue=ServiceBusSubQueue.DEAD_LETTER) as dlq,
            client.get_subscription_receiver("events", "audit", sub_queue=ServiceBusSubQueue.DEAD_LETTER) as audit_dlq,
        ):
            copy = one(billing)
            assert copy.message_id == "event-1" and str(copy) == "created"
            billing.dead_letter_message(copy, reason="Review")
            copy = one(audit)
            assert copy.message_id == "event-1" and str(copy) == "created" and copy.delivery_count == 0
            audit.complete_message(copy)
            dead = one(dlq)
            assert dead.message_id == "event-1" and str(dead) == "created" and dead.dead_letter_reason == "Review"
            dlq.complete_message(dead)
            for name, receiver in [
                ("billing", billing), ("audit", audit), ("billing DLQ", dlq), ("audit DLQ", audit_dlq)
            ]:
                assert not receiver.receive_messages(max_message_count=1, max_wait_time=0.5), f"Extra message in {name}"
