"""Real Table SDK requests against an isolated local database."""
import base64
import tempfile
from datetime import datetime, timezone
from uuid import UUID

from azure.core import MatchConditions
from azure.core.exceptions import ResourceModifiedError
from azure.data.tables import EdmType, EntityProperty, TableServiceClient, UpdateMode
from rest import KEY, server
from storage_sdk import check_retry, race
from table_rest import ITEM, send


def client(port, retry_total=0, **options):
    connection = (
        "DefaultEndpointsProtocol=http;AccountName=devstoreaccount1;"
        f"AccountKey={base64.b64encode(KEY).decode()};"
        f"TableEndpoint=http://127.0.0.1:{port}/devstoreaccount1;"
    )
    return TableServiceClient.from_connection_string(connection, retry_total=retry_total, **options)


check_retry("table", client, lambda service: service.create_table("retry"))
with tempfile.TemporaryDirectory() as directory:
    with server(directory, table=True) as endpoint, client(endpoint.port) as service:
        table = service.create_table("Orders")
        for pk, rk in [("a", "2"), ("b", "1"), ("a", "1")]:
            table.create_entity({"PartitionKey": pk, "RowKey": rk, "Active": True, "Count": 1})
    with server(directory, table=True) as endpoint, client(endpoint.port) as service:
        assert [item.name for item in service.list_tables()] == ["Orders"]
        table = service.get_table_client("Orders")
        invalid = {"Count@odata.type": "Edm.Int64", "Count": "not-an-integer"}
        assert send(endpoint, "MERGE", ITEM, invalid)[0] == 400
        assert table.get_entity("a", "1")["Count"] == 1
        assert len(list(table.list_entities())) == 3
        typed = {"Number": EntityProperty(2**60 + 1, EdmType.INT64),
                 "Id": UUID(int=1), "Bytes": bytes(range(256))}
        table.update_entity({"PartitionKey": "a", "RowKey": "1", **typed}, mode=UpdateMode.MERGE)
        date = {"When@odata.type": "Edm.DateTime", "When": "2026-01-01T05:00:00+05:00"}
        assert send(endpoint, "MERGE", ITEM, date)[0] == 204
        typed["When"] = datetime(2026, 1, 1, tzinfo=timezone.utc)
        for row in (table.get_entity("a", "1"), next(iter(table.list_entities()))):
            assert all(row[key] == value for key, value in typed.items())
        rows = table.query_entities("PartitionKey eq 'a'", results_per_page=1)
        assert [item["RowKey"] for item in rows] == ["1", "2"]
        table.update_entity({"PartitionKey": "a", "RowKey": "1", "Count": 2}, mode=UpdateMode.MERGE)
        entity = table.get_entity("a", "1")
        assert entity["Count"] == 2 and entity["Active"] and entity.metadata["etag"]

        def merge(value):
            try:
                table.update_entity({"PartitionKey": "a", "RowKey": "1", "Winner": value},
                                    mode=UpdateMode.MERGE, etag=entity.metadata["etag"],
                                    match_condition=MatchConditions.IfNotModified)
                return value
            except ResourceModifiedError as error:
                assert error.status_code == 412
                return None

        winner = race(merge)
        assert table.get_entity("a", "1")["Winner"] == winner
        table.delete_entity("a", "1")
        assert len(list(table.list_entities())) == 2
        service.delete_table("Orders")
        assert not list(service.list_tables())
print("Python Table SDK lifecycle, restart, retry and concurrency passed")
