"""Crash recovery check. Uses only a temporary data directory and loopback."""
import argparse
import os
import subprocess
import sqlite3
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path
from urllib.parse import urlsplit

from azure.servicebus import ServiceBusClient, ServiceBusMessage, ServiceBusSubQueue
from azure.servicebus.exceptions import MessagingEntityNotFoundError, ServiceBusConnectionError

ROOT = Path(__file__).resolve().parents[2]
BIN = os.environ.get("AZEMU_BIN", ROOT / "target/debug/azemu")


@contextmanager
def server(directory, *, management=False):
    ports = ["--service-bus-port", "5672", "--service-bus-admin-port", "0"] if management else ["--service-bus-port", "0"]
    process = subprocess.Popen(
        [BIN, "start", "--port", "0", *ports, "--data-dir", directory],
        stdout=subprocess.PIPE, text=True,
    )
    try:
        assert process.stdout.readline().startswith("http://")
        endpoint = process.stdout.readline().strip()
        assert endpoint.startswith("sb://127.0.0.1:")
        admin_port = urlsplit(process.stdout.readline().strip()).port if management else None
        client = ServiceBusClient.from_connection_string(
            f"Endpoint={endpoint};SharedAccessKeyName=RootManageSharedAccessKey;"
            "SharedAccessKey=SAS_KEY_VALUE;UseDevelopmentEmulator=true;", retry_total=0
        )
        yield client, admin_port
    finally:
        process.kill()
        process.wait(timeout=5)
        process.stdout.close()


def receive(receiver):
    [message] = receiver.receive_messages(max_message_count=1, max_wait_time=2)
    return message


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--interop", action="store_true", help="also exercise .NET administration and Node.js on port 5672")
parser.add_argument("--expiry", action="store_true", help="wait for a renewed 60-second lock to expire")
args = parser.parse_args()

with tempfile.TemporaryDirectory() as directory:
    with server(directory) as (client, _):
        try:
            with client.get_queue_sender("missing-queue") as missing:
                missing.send_messages(ServiceBusMessage("no implicit creation"), timeout=5)
        except MessagingEntityNotFoundError:
            pass
        else:
            raise AssertionError("Missing queue accepted a message")
        with client.get_queue_sender("orders") as sender:
            for body in ["completed", "pending", *map(str, range(18))]:
                sender.send_messages(ServiceBusMessage(body), timeout=3)
        receiver = client.get_queue_receiver("orders")
        receiver.complete_message(receive(receiver))
        pending = receive(receiver)
        assert str(pending) == "pending"
        # Kill with the receiver open, without sending a disposition or detach.
    with server(directory) as (client, _), client.get_queue_receiver("orders") as receiver:
        for i in range(18):
            ready = receive(receiver)
            assert str(ready) == str(i)
            receiver.complete_message(ready)
        assert not receiver.receive_messages(max_message_count=1, max_wait_time=1)
    # Advance only the disposable claim, not the system clock.
    with sqlite3.connect(Path(directory) / "servicebus.sqlite") as db:
        assert db.execute("UPDATE messages SET until_ms=1 WHERE locked=1").rowcount == 1
    with server(directory) as (client, _), client.get_queue_receiver("orders") as receiver:
        again = receive(receiver)
        assert str(again) == "pending"
        assert again.sequence_number == pending.sequence_number
        assert again.lock_token != pending.lock_token
        assert again.enqueued_time_utc == pending.enqueued_time_utc
        receiver.complete_message(again)
        assert again.delivery_count == pending.delivery_count + 1
    with server(directory) as (client, _), client.get_queue_receiver("orders") as receiver:
        assert not receiver.receive_messages(max_message_count=1, max_wait_time=1)
print("Crash recovery: pending and ready survived, completed messages stayed deleted")

if args.interop:
    here = Path(__file__).resolve().parent
    admin = ["dotnet", "run", "--file", here / "admin.cs", "--"]
    with tempfile.TemporaryDirectory() as directory:
        with server(directory, management=True) as (_, port):
            subprocess.run([*admin, str(port), "topics"], check=True, timeout=90)
        with server(directory, management=True) as (client, port):
            try:
                with client.get_queue_receiver("events") as invalid:
                    invalid.receive_messages(max_message_count=1, max_wait_time=1)
            except MessagingEntityNotFoundError:
                pass
            else:
                raise AssertionError("Received directly from a topic")
            subprocess.run(["node", here / "client.cjs", "--topics"], check=True, timeout=30)
            with client.get_subscription_receiver("events", "billing", sub_queue=ServiceBusSubQueue.DEAD_LETTER) as dlq:
                dead = receive(dlq)
                assert dead.message_id == "event-1" and dead.dead_letter_reason == "Review"
                dlq.complete_message(dead)
            with client.get_topic_sender("events") as sender:
                sender.send_messages(ServiceBusMessage("python", message_id="event-3"))
            for name in ["audit", "billing"]:
                with client.get_subscription_receiver("events", name) as receiver:
                    item = receive(receiver)
                    assert item.message_id == "event-2" and item.delivery_count == 0
                    if name == "audit":
                        receiver.abandon_message(item)
                        item = receive(receiver)
                        assert item.message_id == "event-2" and item.delivery_count == 1
                    receiver.complete_message(item)
                    item = receive(receiver)
                    assert item.message_id == "event-3"
                    receiver.complete_message(item)
            subprocess.run([*admin, str(port), "delete-topics"], check=True, timeout=90)
    print("Topics: independent delivery, restart, abandon and DLQ passed")
    with tempfile.TemporaryDirectory() as directory:
        with server(directory, management=True) as (client, port):
            subprocess.run([*admin, str(port), "create", "5672"], check=True, timeout=90)
            subprocess.run(["node", here / "client.cjs", "--enqueue"], check=True, timeout=30)
            with client.get_queue_sender("orders") as sender:
                sender.send_messages(ServiceBusMessage("separate"))
        with server(directory, management=True) as (client, port):
            with client.get_queue_receiver("phase-two") as receiver:
                first = receive(receiver)
                assert first.message_id == "dotnet-1" and str(first) == "dotnet"
                receiver.complete_message(first)
                second = receive(receiver)
                assert second.message_id == "node-2" and b"".join(second.body) == bytes([0, 127, 255])
                assert second.application_properties[b"source"] == b"node"
                receiver.complete_message(second)
                with client.get_queue_sender("phase-two") as stale:
                    stale.send_messages(ServiceBusMessage("discard"))
                    subprocess.run([*admin, str(port), "delete"], check=True, timeout=90)
                    subprocess.run([*admin, str(port), "create", "5672"], check=True, timeout=90)
                    try:
                        receiver.receive_messages(max_message_count=1, max_wait_time=2)
                    except MessagingEntityNotFoundError:
                        pass
                    else:
                        raise AssertionError("Deleted receiver remained attached")
                    try:
                        stale.send_messages(ServiceBusMessage("stale"), timeout=3)
                    except (MessagingEntityNotFoundError, ServiceBusConnectionError):
                        # Python 7.15 can map a sender detach to amqp:unknown-error.
                        pass
                    else:
                        raise AssertionError("Deleted sender remained attached")
            with client.get_queue_receiver("phase-two") as fresh:
                message = receive(fresh)
                assert message.message_id == "dotnet-1"
                fresh.complete_message(message)
                assert not fresh.receive_messages(max_message_count=1, max_wait_time=1)
            with client.get_queue_receiver("orders") as receiver:
                message = receive(receiver)
                assert str(message) == "separate"
                receiver.complete_message(message)
    print("Interop: .NET and Node messages recovered by Python, queues isolated")

with tempfile.TemporaryDirectory() as directory:
    with server(directory) as (client, _), client.get_queue_sender("orders") as sender:
        sender.send_messages(ServiceBusMessage("poison"))
        with client.get_queue_receiver("orders") as receiver:
            for count in range(10):
                message = receive(receiver)
                assert message.delivery_count == count
                receiver.abandon_message(message)
    with server(directory) as (client, _):
        with client.get_queue_receiver("orders", sub_queue=ServiceBusSubQueue.DEAD_LETTER) as dlq:
            dead = receive(dlq)
            assert str(dead) == "poison" and dead.dead_letter_reason == "MaxDeliveryCountExceeded"
            dlq.complete_message(dead)
print("DLQ: ten abandonments survived restart")

if args.expiry:
    with tempfile.TemporaryDirectory() as directory, server(directory) as (client, _):
        with client.get_queue_sender("orders") as sender:
            sender.send_messages(ServiceBusMessage("expiry"))
        with client.get_queue_receiver("orders") as owner, client.get_queue_receiver("orders") as other:
            original = receive(owner)
            start = time.monotonic()
            time.sleep(5)
            owner.renew_message_lock(original)
            owner.close()
            [retry] = other.receive_messages(max_message_count=1, max_wait_time=75)
            elapsed = time.monotonic() - start
            assert 64 <= elapsed < 74, elapsed
            assert retry.sequence_number == original.sequence_number
            assert retry.lock_token != original.lock_token and retry.delivery_count == 1
            other.complete_message(retry)
    print("Renewed lock expired and released the message to a waiting receiver")
