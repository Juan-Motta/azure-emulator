# Table Storage · v0.2

Run from `backend/`. No Docker, Azure account or cloud connection is required after dependency installation.

```sh
cargo run --locked -- start --queue-port 10001 --table-port 10002
```

Blob remains enabled by default. Queue and Table are independent opt-ins. The server prints the enabled URLs in Blob, Queue, Table order. Use `--table-port 0` for an available port and `--data-dir PATH` to isolate state. All three share the existing SQLite file. Use synthetic data only: the development key is public.

## Try a partition query

Install `azure-data-tables==12.7.0` in a virtual environment and run this example with the default Table port above:

```python
from azure.data.tables import TableServiceClient

connection = (
    "DefaultEndpointsProtocol=http;AccountName=devstoreaccount1;"
    "AccountKey=Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==;"
    "TableEndpoint=http://127.0.0.1:10002/devstoreaccount1;"
)
with TableServiceClient.from_connection_string(connection) as service:
    table = service.create_table_if_not_exists("Orders")
    table.upsert_entity({"PartitionKey": "west", "RowKey": "001", "Quantity": 3})
    for row in table.query_entities("PartitionKey eq 'west'"):
        print(row["RowKey"], row["Quantity"])
```

The example leaves the entity in place. Stop and restart with the same data directory to reuse it. For other ports change only TableEndpoint. The JavaScript and .NET examples are in the [SDK tests](../tests).

## Supported subset

Paths below follow `/devstoreaccount1/`. Use [Table Shared Key or Shared Key Lite](https://learn.microsoft.com/rest/api/storageservices/authorize-with-shared-key) and JSON. Errors include `x-ms-error-code` and an `odata.error` object.

| Request | Behavior |
| --- | --- |
| POST Tables | Create with `{"TableName":"Orders"}`. Duplicate names return 409. Names are case-insensitive, 3–63 ASCII letters/digits, starting with a letter. |
| GET Tables, GET Tables('Orders') | List or inspect tables. Optional list filter: `TableName eq 'Orders'`. |
| DELETE Tables('Orders') | Immediately delete the table and its entities. |
| POST Orders | Insert a flat JSON entity with string PartitionKey and RowKey. Duplicate keys return 409. Creates return 201 or 204 with `Prefer: return-no-content`. |
| GET Orders(PartitionKey='west',RowKey='001') | Read one entity with Timestamp and an opaque ETag. Escape single quotes in OData strings by doubling them. |
| GET Orders() | List in SQLite binary key order. Optional filter: `PartitionKey eq 'west'`. |
| PUT or MERGE on an entity URL | Replace or merge. Without If-Match, upsert. With `*`, require an existing row. With an ETag, reject stale writes with 412. |
| DELETE on an entity URL | Require If-Match (specific ETag or `*`), then delete the entity only. |

Use `$top` to request a page. Follow [continuation headers](https://learn.microsoft.com/rest/api/storageservices/query-timeout-and-pagination) until absent. Clients must preserve the filter and pass the tokens unchanged. Local pages are bounded at 32 entities or 1,000 table names.

## Write guarantees

Insert, replace and merge validate the **resulting entity** before saving. Rejected updates leave the document, ETag and Timestamp intact. A successful update advances the server's UTC Timestamp by at least one microsecond, even if the clock moves backwards. Use the ETag for concurrency: clients can round timestamps.

- Follow the [JSON payload format](https://learn.microsoft.com/rest/api/storageservices/payload-format-for-table-service-operations). Untyped scalars default to String, Boolean, Int32 or Double. For Int64, send a decimal string with its type, e.g. `{"Count":"42","Count@odata.type":"Edm.Int64"}`. Binary uses Base64, Guid uses a UUID string and DateTime uses RFC 3339 normalized to UTC. A type annotation must accompany its value. Null values are omitted, not deletions.
- [Property limits](https://learn.microsoft.com/rest/api/storageservices/understanding-the-table-service-data-model): 252 custom fields, excluding type annotations and system fields. Names must be nonempty, at most 255 UTF-16 units, with `@` reserved for annotations. Strings allow 32,768 UTF-16 units and binary values allow 65,536 decoded bytes. Keys retain a local 1,024 UTF-8 byte cap.
- The 1 MiB entity check estimates UTF-16 names and strings, decoded binary and fixed-width scalars. The request body and stored JSON also each have a local 1 MiB cap. Escaping and Base64 expansion can reach those caps first. This is not exact Azure storage accounting.

No migration rewrites existing data. If an older build saved an invalid typed value, read it via REST and replace the entity with a corrected PUT using its ETag.

This is not a general OData implementation. No arbitrary property filters, projections, batch transactions, access policies, SAS, or Entra ID. The [portal](../../frontend/README.md#try-table-storage) supports key-based queries. Unsupported query operators are rejected rather than returning unfiltered data.

## Reproduce

After `cargo build --locked`, each script starts an isolated instance on an ephemeral port. Use isolated Python and Node environments. The .NET file-based app restores its pinned package on first use.

```sh
python3 -B tests/table_rest.py -v
python3 -m pip install azure-data-tables==12.7.0
python3 -B tests/table_sdk.py
npm install --no-save --package-lock=false @azure/data-tables@13.3.2
node tests/table.cjs
dotnet run --file tests/table.cs
```

## Closure evidence

The v0.2 Table subset is closed locally for the scenarios above. Python 12.7.0, JavaScript 13.3.2 and .NET 12.13.0 exercised table creation and listing, entity creation, partition queries, merge, read and deletion. Python also verified restart, one-row pages, typed round trips and both point reads and listing after an invalid Int64 merge. A single malformed value used to break enumeration of the entire page.

Signed REST regressions cover competing writers, stale ETags, replacement, duplicate keys, escaped literals, pagination, final entity limits and clock rollback. These checks run against the emulator, not a live Azure account.
