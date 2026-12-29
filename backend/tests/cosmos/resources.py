"""Run from the disposable SDK directory with probe.py and the three clients."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from azure.core import MatchConditions
from azure.cosmos import PartitionKey
from azure.cosmos.exceptions import CosmosHttpResponseError

from client import connect, expect
from probe import certificate


@contextmanager
def server(binary, root):
    args = [binary, "start", "--port", "0", "--cosmos-port", "0",
            "--tls-cert", root / "server.pem", "--tls-key", root / "server.key",
            "--data-dir", root / "state"]
    with subprocess.Popen(args, stdout=subprocess.PIPE, text=True) as process:
        try:
            assert process.stdout.readline().startswith("http://127.0.0.1:")
            url = process.stdout.readline().strip()
            assert url.startswith("https://127.0.0.1:"), url
            with connect(url + "/") as client:
                yield client, url.rsplit(":", 1)[1]
        finally:
            process.terminate()


binary = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    work = Path.cwd()
    os.chdir(root)
    certificate()
    os.chdir(work)
    ca = str(root / "ca.pem")
    os.environ["REQUESTS_CA_BUNDLE"] = ca
    with server(binary, root) as (client, port):
        def create_store(_):
            try:
                return client.create_database("Store")
            except CosmosHttpResponseError as error:
                assert error.status_code == 409, error
                return None

        with ThreadPoolExecutor(max_workers=16) as pool:
            results = list(pool.map(create_store, range(16)))
        (db,) = [result for result in results if result is not None]
        db_info = db.read()
        with expect(409):
            client.create_database("Store")
        with expect(404):
            client.get_database_client("store").read()
        for name in ["Orders", "Products"]:
            db.create_container(name, partition_key=PartitionKey(path="/tenant"))
        with expect(409):
            db.create_container("Orders", partition_key=PartitionKey(path="/tenant"))
        original = db.get_container_client("Orders").read()
        orders = db.get_container_client("Orders")
        first = orders.create_item({"id": "same", "tenant": "a", "old": True})
        orders.create_item({"id": "same", "tenant": "b", "value": 2})
        with expect(409):
            orders.create_item({"id": "same", "tenant": "a"})
        with expect(404):
            orders.read_item("same", partition_key="missing")
        updated = orders.replace_item("same", {"id": "same", "tenant": "a", "value": 1},
                                      etag=first["_etag"], match_condition=MatchConditions.IfNotModified)
        assert "old" not in updated and updated["_rid"] == first["_rid"]
        assert updated["_etag"] != first["_etag"]
        with expect(412):
            orders.delete_item("same", partition_key="a", etag=first["_etag"],
                               match_condition=MatchConditions.IfNotModified)
        race = orders.upsert_item({"id": "race", "tenant": "b"})

        def replace_once(n):
            try:
                return orders.replace_item("race", {"id": "race", "tenant": "b", "n": n},
                                           etag=race["_etag"], match_condition=MatchConditions.IfNotModified)
            except CosmosHttpResponseError as error:
                assert error.status_code == 412, error
                return None

        with ThreadPoolExecutor(max_workers=8) as pool:
            winners = [doc for doc in pool.map(replace_once, range(8)) if doc is not None]
        assert winners == [orders.read_item("race", partition_key="b")]
        other = client.create_database("Other")
        other.create_container("Orders", partition_key=PartitionKey(path="/region"))

    with server(binary, root) as (client, port):
        assert {d["id"] for d in client.list_databases(max_item_count=1)} == {"Store", "Other"}
        db = client.get_database_client("Store")
        assert db.read() == db_info
        assert {c["id"] for c in db.list_containers(max_item_count=1)} == {"Orders", "Products"}
        assert db.get_container_client("Orders").read() == original
        assert original["partitionKey"]["paths"] == ["/tenant"]
        orders = db.get_container_client("Orders")
        assert orders.read_item("same", partition_key="a") == updated
        assert orders.read_item("same", partition_key="b")["value"] == 2
        products = db.get_container_client("Products")
        for tenant, price in [("a", 10), ("a", 20), ("b", 30)]:
            products.create_item({"id": str(price), "tenant": tenant, "price": price})
        rows = list(products.query_items(
            query="SELECT c.id, c.price FROM c WHERE c.price >= @min",
            parameters=[{"name": "@min", "value": 10}], partition_key="a", max_item_count=1))
        assert sorted(rows, key=lambda r: r["price"]) == [{"id": "10", "price": 10}, {"id": "20", "price": 20}]
        assert sorted(products.query_items(
            query="SELECT VALUE c.price FROM c WHERE c.price > 10",
            enable_cross_partition_query=True, max_item_count=1)) == [20, 30]
        top = list(products.query_items(
            query="SELECT TOP @n VALUE c.id FROM c WHERE c.price >= 10 AND c.price < 40",
            parameters=[{"name": "@n", "value": 2}], enable_cross_partition_query=True, max_item_count=1))
        assert len(set(top)) == len(top) == 2
        assert not list(products.query_items(
            query="SELECT * FROM c WHERE c.tenant = @tenant",
            parameters=[{"name": "@tenant", "value": "a' OR true"}], partition_key="a"))
        with expect(400):
            list(products.query_items(query="SELECT * FROM c WHERE c.id = @missing", partition_key="a"))
        escaped = list(products.query_items(
            query=r"SELECT VALUE c.id FROM c WHERE c.tenant = '\u0061'",
            enable_cross_partition_query=True, max_item_count=1))
        assert sorted(escaped) == ["10", "20"]
        # Sort a full page of misses before the prices queried here and by JS and .NET.
        for i in range(128):
            products.create_item({"id": f"0-{i}", "tenant": "a"})
        sparse = products.query_items(query="SELECT TOP 2 VALUE c.price FROM c WHERE c.price >= 10",
                                      partition_key="a", max_item_count=1)
        assert sorted(sparse) == [10, 20]
        print("Python: escaped literals, parameterized, paged and cross-partition queries passed", flush=True)
        orders.delete_item("same", partition_key="a")
        with expect(404):
            orders.read_item("same", partition_key="a")
        print("Python: partitioned CRUD, conditional writes and restart passed", flush=True)
        print("Python: resources, concurrent creates, conflicts, pagination and restart passed", flush=True)
        subprocess.run(["node", "client.cjs", port, "resources"], check=True,
                       env={**os.environ, "NODE_EXTRA_CA_CERTS": ca}, timeout=60)
        subprocess.run(["dotnet", "run", "--file", "client.cs", "--", port, ca, "resources"],
                       check=True, timeout=120)
        client.delete_database("Store")
        with expect(404):
            db.get_container_client("Orders").read()
        recreated = client.create_database("Store")
        assert recreated.read()["_rid"] != db_info["_rid"]
        assert list(recreated.list_containers()) == []
        fresh = recreated.create_container("Orders", partition_key=PartitionKey(path="/tenant"))
        with expect(404):
            fresh.read_item("same", partition_key="b")
        sibling = client.get_database_client("Other").get_container_client("Orders").read()
        assert sibling["partitionKey"]["paths"] == ["/region"]
        print("Cascade, isolation and recreation passed")
