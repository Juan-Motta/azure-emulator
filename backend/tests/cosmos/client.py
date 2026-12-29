import base64
import os
import sys
from contextlib import contextmanager
from urllib.parse import urlsplit

from azure.core import MatchConditions
from azure.core.pipeline.transport import RequestsTransport
from azure.cosmos import CosmosClient
from azure.cosmos.exceptions import CosmosHttpResponseError

KEY = b"0123456789abcdef" * 2


class LocalTransport(RequestsTransport):
    def __init__(self, url):
        super().__init__()
        self.endpoint = urlsplit(url)

    def send(self, request, **kwargs):
        # This SDK otherwise disables certificate checks for loopback.
        if urlsplit(request.url)[:2] != self.endpoint[:2]:
            raise ValueError("Unexpected account endpoint")
        kwargs["connection_verify"] = os.environ["REQUESTS_CA_BUNDLE"]
        return super().send(request, **kwargs)


def connect(url, key=KEY):
    return CosmosClient(
        url, credential=base64.b64encode(key).decode(),
        connection_mode="Gateway", enable_endpoint_discovery=False,
        transport=LocalTransport(url), retry_total=0,
    )


@contextmanager
def expect(status):
    try:
        yield
    except CosmosHttpResponseError as error:
        assert error.status_code == status, error
    else:
        raise AssertionError(f"Expected HTTP {status}")


def resources(client):
    db = client.get_database_client("Store")
    orders = db.get_container_client("Orders")
    assert orders.read()["partitionKey"]["paths"] == ["/tenant"]
    for tenant, value in [("a", 1), ("b", 2)]:
        assert orders.read_item("same", partition_key=tenant)["value"] == value

    doc = {"id": "python", "tenant": "a", "value": 1}
    first = orders.create_item(doc)
    condition = dict(etag=first["_etag"], match_condition=MatchConditions.IfNotModified)
    updated = orders.replace_item("python", {**doc, "value": 2}, **condition)
    assert updated["_etag"] and updated["_etag"] != first["_etag"]
    with expect(412):
        orders.replace_item("python", doc, **condition)
    saved = orders.read_item("python", partition_key="a")
    assert saved["value"] == 2 and saved["_etag"] == updated["_etag"]
    orders.delete_item("python", partition_key="a")
    with expect(404):
        orders.read_item("python", partition_key="a")

    products = db.get_container_client("Products")
    pages = products.query_items(
        query="SELECT VALUE c.price FROM c WHERE c.price >= @min",
        parameters=[{"name": "@min", "value": 10}], partition_key="a", max_item_count=1).by_page()
    prices = []
    for page in pages:
        items = list(page)
        assert len(items) <= 1, "Page exceeded max_item_count"
        prices.extend(items)
        if len(prices) < 2:
            assert pages.continuation_token, "Missing continuation token"
    assert sorted(prices) == [10, 20]
    prices = products.query_items(query="SELECT VALUE c.price FROM c WHERE c.price > 10",
                                  enable_cross_partition_query=True, max_item_count=1)
    assert sorted(prices) == [20, 30]


def read(url, key, *, check_resources=False):
    with connect(url, key) as client:
        account = client.get_database_account()
        assert account.ConsistencyPolicy["defaultConsistencyLevel"] == "Session"
        local = [{"name": "Local", "databaseAccountEndpoint": url}]
        assert account.ReadableLocations == account.WritableLocations == local
        if check_resources:
            resources(client)


if __name__ == "__main__":
    url = f"https://127.0.0.1:{int(sys.argv[1])}/"
    read(url, KEY, check_resources=sys.argv[3:] == ["cosmos"])
    with expect(401):
        read(url, b"0" * 32)
    print("Python: Gateway discovery and 401 passed")
