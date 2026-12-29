"""Run against an isolated local endpoint with the official Python SDK."""
import base64
import tempfile

from azure.storage.queue import QueueServiceClient
from rest import KEY, server
from storage_sdk import check_retry, race


def client(port, retry_total=0, **options):
    connection = (
        "DefaultEndpointsProtocol=http;AccountName=devstoreaccount1;"
        f"AccountKey={base64.b64encode(KEY).decode()};"
        f"QueueEndpoint=http://127.0.0.1:{port}/devstoreaccount1;"
    )
    return QueueServiceClient.from_connection_string(connection, retry_total=retry_total, **options)


check_retry("queue", client, lambda service: service.create_queue("retry"))
with tempfile.TemporaryDirectory() as directory:
    with server(directory, queue=True) as endpoint, client(endpoint.port) as service:
        queue = service.get_queue_client("jobs")
        queue.create_queue()
        sent = queue.send_message("one & two <three> ☕")
    with server(directory, queue=True) as endpoint, client(endpoint.port) as service:
        queue = service.get_queue_client("jobs")
        service.create_queue("jobs-two")
        names = [q.name for q in service.list_queues(name_starts_with="jobs", results_per_page=1)]
        assert names == ["jobs", "jobs-two"]
        peek = queue.peek_messages()[0]
        assert peek.id == sent.id and peek.content == "one & two <three> ☕"
        message = race(lambda _: next(iter(queue.receive_messages()), None))
        assert message.id == sent.id and message.dequeue_count == 1
        assert not queue.peek_messages()
        updated = queue.update_message(message, content="updated & visible", visibility_timeout=0)
        assert updated.pop_receipt and queue.peek_messages()[0].content == "updated & visible"
        queue.delete_message(updated)
        queue.send_message("clear this")
        queue.clear_messages()
        assert not queue.peek_messages()
        service.delete_queue("jobs-two")
        queue.delete_queue()
print("Queue SDK lifecycle, restart, retry and concurrency passed")
