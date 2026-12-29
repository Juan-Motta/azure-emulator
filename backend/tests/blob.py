"""Run against a freshly built local binary with azure-storage-blob installed."""
import base64
from tempfile import TemporaryDirectory
from azure.storage.blob import BlobServiceClient
from azure.core.exceptions import (
    ClientAuthenticationError, ResourceExistsError, ResourceNotFoundError,
)

from rest import KEY, server
from storage_sdk import check_retry, race


def expect(error, operation):
    try:
        operation()
    except error:
        return
    raise AssertionError(f"Expected {error}")


def client_for(port, retry_total=0, **options):
    return BlobServiceClient(f"http://127.0.0.1:{port}/devstoreaccount1", credential=base64.b64encode(KEY).decode(),
                             retry_total=retry_total, **options)


check_retry("blob", client_for, lambda service: service.create_container("retry"))
with TemporaryDirectory() as data:
    name, payload = "folder/a & b.txt", b"\x00hello\xff"
    with server(data) as endpoint, client_for(endpoint.port) as client:
        container = client.create_container("documents")
        expect(ResourceExistsError, container.create_container)
        blob = container.upload_blob(name, payload)
        expect(ResourceExistsError, lambda: blob.upload_blob(b"wrong"))
        container.upload_blob("empty", b"")
        with BlobServiceClient(client.url, credential="AAAA", retry_total=0) as bad:
            expect(ClientAuthenticationError, lambda: bad.delete_container("documents"))

    with server(data) as endpoint, client_for(endpoint.port) as client:
        assert [c.name for c in client.list_containers()] == ["documents"]
        container = client.get_container_client("documents")
        assert [b.name for b in container.list_blobs(results_per_page=1)] == ["empty", name]
        blob = container.get_blob_client(name)
        assert blob.get_blob_properties().size == len(payload)
        assert blob.download_blob().readall() == payload
        assert blob.download_blob(offset=1, length=3).readall() == b"hel"
        assert container.download_blob("empty").readall() == b""

        def upload(value):
            try:
                container.upload_blob("race", str(value).encode(), overwrite=False)
                return value
            except ResourceExistsError as error:
                assert error.status_code == 409
                return None

        winner = race(upload)
        assert container.download_blob("race").readall() == str(winner).encode()
        container.delete_blob("race")
        blob.delete_blob()
        expect(ResourceNotFoundError, blob.get_blob_properties)
        container.delete_container()
        assert not list(client.list_containers())
print("Blob SDK lifecycle, restart, retry and concurrency passed")
