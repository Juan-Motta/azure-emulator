"""Signed Table HTTP contract checks, using only the standard library."""
import base64
import email.utils
import hmac
import http.client
import json
import sqlite3
import tempfile
import unittest
from contextlib import closing
from datetime import datetime
from pathlib import Path
from concurrent.futures import ThreadPoolExecutor

from rest import KEY, server

ENTITY = {"PartitionKey": "a", "RowKey": "1", "active": True, "count": 1}
ITEM = "Orders(PartitionKey='a',RowKey='1')"


def send(client, method, resource, obj=None, etag=None, lite=False, key=KEY):
    path = "/devstoreaccount1/" + resource
    date = email.utils.formatdate(usegmt=True)
    headers = {"x-ms-date": date, "x-ms-version": "2023-11-03", "Accept": "application/json"}
    data = None
    if obj is not None:
        data = json.dumps(obj).encode()
        headers["Content-Type"] = "application/json"
    if etag:
        headers["If-Match"] = etag
    signed = date + "\n/devstoreaccount1" + path.split("?")[0]
    if not lite:
        signed = method + "\n\n" + headers.get("Content-Type", "") + "\n" + signed
    scheme = "SharedKeyLite" if lite else "SharedKey"
    signature = base64.b64encode(hmac.digest(key, signed.encode(), "sha256")).decode()
    headers["Authorization"] = f"{scheme} devstoreaccount1:{signature}"
    client.request(method, path, data, headers)
    response = client.getresponse()
    body = response.read()
    return response.status, json.loads(body) if body else None, response.headers


class Tables(unittest.TestCase):
    def setUp(self):
        self.directory = self.enterContext(tempfile.TemporaryDirectory())
        self.client = self.enterContext(server(self.directory, table=True))
        self.check(201, "POST", "Tables", {"TableName": "Orders"})

    def check(self, status, *args, **kwargs):
        actual, body, headers = send(self.client, *args, **kwargs)
        self.assertEqual(actual, status, str(body)[:200])
        self.assertIn("x-ms-request-id", headers)
        if status >= 400:
            self.assertEqual(body["odata.error"]["code"], headers["x-ms-error-code"])
        return body, headers

    def test_double_roundtrip(self):
        data = {"PartitionKey": "p", "RowKey": "r", "Price": 14.112000805986721,
                "Price@odata.type": "Edm.Double", "Offset": -95.89242746631385}
        created, _ = self.check(201, "POST", "Orders", data)
        point, _ = self.check(200, "GET", "Orders(PartitionKey='p',RowKey='r')")
        page, _ = self.check(200, "GET", "Orders()")
        for item in (created, point, page["value"][0]):
            for field in ("Price", "Offset"):
                self.assertEqual(item[field], data[field])

    def test_lifecycle(self):
        self.check(409, "POST", "Tables", {"TableName": "orders"})
        self.check(403, "DELETE", "Tables('Orders')", key=b"wrong")
        self.check(201, "POST", "Orders", ENTITY)
        self.check(409, "POST", "Orders", ENTITY)
        entity, headers = self.check(200, "GET", ITEM, lite=True)
        self.assertTrue(entity["Timestamp"])
        self.assertEqual(entity["odata.etag"], headers["ETag"])
        _, changed = self.check(204, "MERGE", ITEM, {"count": 2}, headers["ETag"])
        self.assertNotEqual(changed["ETag"], headers["ETag"])
        self.check(412, "DELETE", ITEM, etag=headers["ETag"])
        entity, _ = self.check(200, "GET", ITEM)
        self.assertTrue(entity["active"])
        self.assertEqual(entity["count"], 2)
        self.check(204, "PUT", ITEM, {"count": 3}, "*")
        self.assertNotIn("active", self.check(200, "GET", ITEM)[0])
        self.check(204, "DELETE", ITEM, etag="*")
        self.check(404, "GET", ITEM)
        self.check(204, "MERGE", ITEM, {"count": 4})
        self.check(204, "DELETE", "Tables('Orders')")
        self.check(201, "POST", "Tables", {"TableName": "Orders"})
        self.check(404, "GET", ITEM)

    def test_invalid_types_are_atomic(self):
        self.check(400, "POST", "Orders", dict(ENTITY, count=2**31))
        self.check(201, "POST", "Orders", ENTITY)
        before, h = self.check(200, "GET", ITEM)
        for kind, value in [("Int64", "bad"), ("Int64", str(2**63)), ("Int32", 1.5),
                            ("Binary", "!"), ("Guid", "bad"), ("Boolean", 1),
                            ("DateTime", "2025-02-29T00:00:00Z"), ("Double", "abc"),
                            ("String", False), ("Unknown", "x")]:
            _, error = self.check(400, "MERGE", ITEM, {"count": value, "count@odata.type": "Edm." + kind})
            self.assertEqual(error["x-ms-error-code"], "InvalidValueType")
        self.check(400, "MERGE", ITEM, {"count@odata.type": "Edm.String"})
        self.check(400, "PUT", ITEM, {"x": [1]}, "*")
        self.assertEqual(self.check(200, "GET", ITEM)[0], before)
        self.check(204, "MERGE", ITEM, {"count": "42", "count@odata.type": "Edm.Int64"}, h["ETag"])
        self.check(204, "MERGE", ITEM, {"count": 1})
        self.assertNotIn("count@odata.type", self.check(200, "GET", ITEM)[0])

    def test_final_property_limits(self):
        fields = {f"p{i}": i for i in range(250)}
        fields.update(text="😊" * 16384, raw=base64.b64encode(bytes(65536)).decode())
        fields["raw@odata.type"] = "Edm.Binary"
        self.check(204, "PUT", ITEM, fields)
        before, _ = self.check(200, "GET", ITEM)
        for update, code in [
            ({"extra": 1}, "TooManyProperties"),
            ({"text": fields["text"] + "x"}, "PropertyValueTooLarge"),
            ({"raw": base64.b64encode(bytes(65537)).decode(), "raw@odata.type": "Edm.Binary"},
             "PropertyValueTooLarge"),
            ({f"p{i}": "x" * 32768 for i in range(15)}, "EntityTooLarge"),
        ]:
            _, error = self.check(400, "MERGE", ITEM, update)
            self.assertEqual(error["x-ms-error-code"], code)
            self.assertEqual(self.check(200, "GET", ITEM)[0], before)

    def test_property_names_and_nulls(self):
        name = "a" * 255
        self.check(204, "PUT", ITEM, {name: 4, "n": "1", "n@odata.type": "Edm.Int64"})
        before = self.check(200, "GET", ITEM)[0]
        for field, code in [(name + "b", "PropertyNameTooLong"), ("", "PropertyNameInvalid"),
                            ("n@odata.other", "PropertyNameInvalid")]:
            _, h = self.check(400, "MERGE", ITEM, {field: 1})
            self.assertEqual(h["x-ms-error-code"], code)
        self.assertEqual(self.check(200, "GET", ITEM)[0], before)
        self.check(204, "MERGE", ITEM, {"n": None, "n@odata.type": "Edm.String"})
        entity = self.check(200, "GET", ITEM)[0]
        self.assertEqual(entity["n"], "1")
        self.assertEqual(entity["n@odata.type"], "Edm.Int64")

    def test_legacy_annotation_requires_repair(self):
        self.check(201, "POST", "Orders", ENTITY)
        with closing(sqlite3.connect(Path(self.directory) / "blob.sqlite")) as db:
            db.execute("""UPDATE entities SET document=json_set(document, '$."old@odata.type"', 'Edm.Int64')""")
            db.commit()
        before, h = self.check(200, "GET", ITEM)
        self.assertEqual(before["old@odata.type"], "Edm.Int64")
        self.check(400, "MERGE", ITEM, {"count": 22})
        self.assertEqual(self.check(200, "GET", ITEM)[0], before)
        self.check(204, "PUT", ITEM, ENTITY, h["ETag"])
        self.assertNotIn("old@odata.type", self.check(200, "GET", ITEM)[0])

    def test_timestamp_survives_clock_rollback(self):
        self.check(201, "POST", "Orders", ENTITY)
        stamp = "2099-01-01T00:00:00.000Z"
        with closing(sqlite3.connect(Path(self.directory) / "blob.sqlite")) as db:
            db.execute("UPDATE entities SET document=json_set(document, '$.Timestamp', ?)", (stamp,))
            db.commit()
        for method in ("PUT", "MERGE", "PATCH"):
            self.check(204, method, ITEM, {"Timestamp": "1900-01-01T00:00:00Z"}, "*")
            current = self.check(200, "GET", ITEM)[0]["Timestamp"]
            self.assertGreater(datetime.fromisoformat(current), datetime.fromisoformat(stamp))
            stamp = current

    def test_query_and_continuation(self):
        for pk, rk in [("a", "2"), ("b", "1"), ("a", "1")]:
            self.check(201, "POST", "Orders", dict(ENTITY, PartitionKey=pk, RowKey=rk))
        query = "Orders()?$filter=PartitionKey%20eq%20'a'&$top=1"
        first, h = self.check(200, "GET", query)
        self.assertEqual([e["RowKey"] for e in first["value"]], ["1"])
        query += "&NextPartitionKey=" + h["x-ms-continuation-NextPartitionKey"]
        query += "&NextRowKey=" + h["x-ms-continuation-NextRowKey"]
        last, h = self.check(200, "GET", query)
        self.assertEqual([e["RowKey"] for e in last["value"]], ["2"])
        self.assertNotIn("x-ms-continuation-NextRowKey", h)
        self.check(501, "GET", "Orders()?$filter=count%20gt%200")

    def test_escaped_keys_and_key_mismatch(self):
        self.check(201, "POST", "Orders", {"PartitionKey": "O'Brien", "RowKey": "café", "v": "😊"})
        path = "orders(PartitionKey='O''Brien',RowKey='caf%C3%A9')"
        self.assertEqual(self.check(200, "GET", path)[0]["v"], "😊")
        self.check(400, "PUT", path, {"RowKey": "different"}, "*")
        self.assertEqual(self.check(200, "GET", path)[0]["v"], "😊")

    def test_conditional_delete_never_drops_table(self):
        self.check(201, "POST", "Orders", ENTITY)
        self.check(501, "DELETE", "Tables('Orders')", etag='"stale"')
        self.check(200, "GET", ITEM)

    def test_table_pages(self):
        self.check(201, "POST", "Tables", {"TableName": "Sales"})
        first, h = self.check(200, "GET", "Tables?$top=1")
        self.assertEqual(first["value"], [{"TableName": "Orders"}])
        page = "Tables?$top=1&NextTableName=" + h["x-ms-continuation-NextTableName"]
        last, h = self.check(200, "GET", page)
        self.assertEqual(last["value"], [{"TableName": "Sales"}])
        self.assertNotIn("x-ms-continuation-NextTableName", h)

    def test_competing_updates(self):
        _, h = self.check(201, "POST", "Orders", ENTITY)
        def update(count):
            client = http.client.HTTPConnection("127.0.0.1", self.client.port, timeout=5)
            try:
                return send(client, "MERGE", ITEM, {"count": count}, h["ETag"])[0], count
            finally:
                client.close()
        with ThreadPoolExecutor(2) as pool:
            results = sorted(pool.map(update, [2, 3]))
        self.assertEqual([s for s, _ in results], [204, 412])
        self.assertEqual(self.check(200, "GET", ITEM)[0]["count"], results[0][1])


if __name__ == "__main__":
    unittest.main()
