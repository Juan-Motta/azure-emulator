"""Signed Blob HTTP regression tests and local timing probe (standard library only)."""
import base64
import email.utils
import hashlib
import hmac
import http.client
import os
import sqlite3
import statistics
import sys
import time
import subprocess
import tempfile
import unittest
import urllib.parse
import xml.etree.ElementTree as ET
from contextlib import contextmanager, ExitStack, closing

KEY = base64.b64decode("Eby8vdM02xNOcqFlqUwJPLlmEtlCDXJ1OUzFT50uSRZ6IFsuFq2UVErCz4I6tq/K1SZFPTOtr/KBHBeksoGMGw==")
LIMIT = 8 * 1024 * 1024
FIELDS = ("content-encoding content-language content-length content-md5 content-type date "
          "if-modified-since if-match if-none-match if-unmodified-since range").split()


@contextmanager
def server(directory, *, queue=False, table=False, extra=()):
    binary = os.environ.get("AZEMU_BIN", "target/debug/azemu")
    storage = ["--ephemeral"] if directory is None else ["--data-dir", directory]
    args = [binary, "start", "--port", "0", *storage, *extra]
    if queue:
        args.extend(["--queue-port", "0"])
    if table:
        args.extend(["--table-port", "0"])
    with subprocess.Popen(args,
                          stdout=subprocess.PIPE, text=True) as process:
        try:
            for _ in range(int(queue) + int(table)):
                process.stdout.readline()  # Blob, then optional Queue and Table.
            port = urllib.parse.urlsplit(process.stdout.readline().strip()).port
            if not port:
                raise RuntimeError("No endpoint from azemu")
            connection = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
            try:
                yield connection
            finally:
                connection.close()
        finally:
            process.terminate()


def signed(method, suffix, data=b"", *, resource="docs", **headers):
    path = "/devstoreaccount1" + ("/" + resource if resource else "") + suffix
    headers["x-ms-date"] = email.utils.formatdate(usegmt=True)
    headers["x-ms-version"] = "2023-11-03"
    if method == "PUT" and suffix.startswith("/"):
        headers["x-ms-blob-type"] = "BlockBlob"
    if data:
        headers["content-length"] = str(len(data))
    fields = [method] + [headers.get(k, "") for k in FIELDS]
    fields.extend(f"{k}:{headers[k]}" for k in sorted(headers) if k.startswith("x-ms-"))
    resource = urllib.parse.urlsplit(path)
    fields.append("/devstoreaccount1" + resource.path)
    fields.extend(f"{k}:{v}" for k, v in sorted(urllib.parse.parse_qsl(resource.query)))
    signature = hmac.digest(KEY, "\n".join(fields).encode(), "sha256")
    headers["Authorization"] = "SharedKey devstoreaccount1:" + base64.b64encode(signature).decode()
    return path, headers


def request(client, method, suffix, data=b"", **headers):
    path, headers = signed(method, suffix, data, **headers)
    client.request(method, path, data, headers)
    response = client.getresponse()
    return response.status, response.read(), response.headers


def pending_request(stack, client, method, suffix, data):
    # 100 Continue confirms that validation finished and body reception started.
    conn = stack.enter_context(closing(http.client.HTTPConnection(
        "127.0.0.1", client.port, timeout=8)))
    path, headers = signed(method, suffix, data, expect="100-continue")
    conn.putrequest(method, path)
    for key, value in headers.items():
        conn.putheader(key, value)
    conn.endheaders()
    stream = stack.enter_context(conn.sock.makefile("rb"))
    status = stream.readline()
    if b"100 Continue" not in status or stream.readline() != b"\r\n":
        raise AssertionError(f"Expected 100 Continue, got {status!r}")
    return conn


class LegacyDatabase(unittest.TestCase):
    def test_upgrade_preserves_existing_blob(self):
        with tempfile.TemporaryDirectory() as directory:
            with closing(sqlite3.connect(os.path.join(directory, "blob.sqlite"))) as db:
                db.executescript("""
                    CREATE TABLE containers(name TEXT PRIMARY KEY, modified TEXT, etag TEXT);
                    CREATE TABLE blobs(container TEXT REFERENCES containers(name) ON DELETE CASCADE,
                        name TEXT, modified TEXT, etag TEXT, mime TEXT, data BLOB,
                        PRIMARY KEY(container, name));
                    INSERT INTO containers VALUES('docs','Thu, 01 Jan 1970 00:00:00 GMT','"c"');
                    INSERT INTO blobs VALUES('docs','old','Thu, 01 Jan 1970 00:00:00 GMT',
                        '"old"','text/plain',X'610062');
                """)
            for _ in range(2):
                with server(directory) as client:
                    status, body, headers = request(client, "GET", "/old")
                    self.assertEqual((status, body, headers["ETag"]), (200, b"a\x00b", '"old"'))
                    self.assertEqual(headers["Content-Type"], "text/plain")
                    self.assertEqual(request(client, "PUT", "/new", b"hello")[0], 201)


class BlobContract(unittest.TestCase):
    def setUp(self):
        self.data = self.enterContext(tempfile.TemporaryDirectory())
        self.running = self.enterContext(ExitStack())
        self.client = self.running.enter_context(server(self.data))
        self.check(201, "PUT", "?restype=container")
        self.check(201, "PUT", "/item", b"original")

    def check(self, expected, method, suffix, data=b"", **headers):
        status, body, result = request(self.client, method, suffix, data, **headers)
        self.assertEqual(status, expected, body[:150])
        return body, result

    def test_connection_after_missing_container(self):
        self.check(202, "DELETE", "?restype=container")
        _, headers = self.check(404, "PUT", "/item", b"x" * 65536)
        self.assertEqual(headers["x-ms-error-code"], "ContainerNotFound")
        self.check(201, "PUT", "?restype=container")  # Automatic reconnect.
        self.assertEqual(headers["Connection"], "close")
        self.check(404, "HEAD", "/item")

    def test_consumed_body_keeps_connection(self):
        sock = self.client.sock
        data = b"x" * 65536
        self.check(201, "PUT", "/item", data)
        _, headers = self.check(400, "PUT", "/item", b"bad", **{"content-md5": "invalid"})
        self.assertEqual(headers["x-ms-error-code"], "InvalidMd5")
        self.assertEqual(self.check(200, "GET", "/item")[0], data)
        self.assertIs(self.client.sock, sock)

    def test_if_match_reads(self):
        _, original = self.check(200, "HEAD", "/item")
        tag = original["ETag"]
        for method in ("GET", "HEAD"):
            for value in (tag, tag.strip('"'), "*", f'"other,tag", {tag}'):
                body, result = self.check(200, method, "/item", **{"if-match": value})
                self.assertEqual(result["ETag"], tag)
                self.assertEqual(body, b"original" if method == "GET" else b"")
        match = {"if-match": tag}
        body, _ = self.check(206, "GET", "/item", range="bytes=1-3", **match)
        self.assertEqual(body, b"rig")
        other = {"if-match": f'"opaque,{tag[1:-1]},old"'}
        for method, headers in (("GET", {}), ("HEAD", {}), ("GET", {"range": "bytes=1-3"})):
            self.check(412, method, "/item", **other, **headers)

        self.check(201, "PUT", "/item", b"replacement")
        for method, headers in (("HEAD", {}), ("GET", {}), ("GET", {"range": "bytes=1-3"})):
            body, result = self.check(412, method, "/item", **match, **headers)
            self.assertEqual(result["x-ms-error-code"], "ConditionNotMet")
            if method == "HEAD":
                self.assertEqual(body, b"")
            else:
                self.assertEqual(ET.fromstring(body).findtext("Code"), "ConditionNotMet")
        self.check(501, "PUT", "/item", b"", **match)
        body, result = self.check(412, "DELETE", "/item", **match)
        self.assertEqual(result["x-ms-error-code"], "ConditionNotMet")
        self.assertEqual(ET.fromstring(body).findtext("Code"), "ConditionNotMet")
        self.assertEqual(self.check(200, "GET", "/item")[0], b"replacement")

    def test_missing_length_does_not_truncate(self):
        _, before = self.check(200, "HEAD", "/item")
        # HTTPConnection.request would automatically add Content-Length: 0.
        path, headers = signed("PUT", "/item")
        self.client.putrequest("PUT", path)
        for key, value in headers.items():
            self.client.putheader(key, value)
        self.client.endheaders()
        response = self.client.getresponse()
        self.assertEqual(response.status, 411)
        self.assertEqual(response.headers["x-ms-error-code"], "MissingContentLengthHeader")
        self.assertEqual(ET.fromstring(response.read()).findtext("Code"), "MissingContentLengthHeader")
        self.running.close()
        with server(self.data) as client:
            self.client = client
            body, stored = self.check(200, "GET", "/item")
            self.assertEqual((body, stored["ETag"]), (b"original", before["ETag"]))
            self.check(201, "PUT", "/item", b"")
            self.assertEqual(self.check(200, "GET", "/item")[0], b"")

    def test_client_request_id(self):
        key = "x-ms-client-request-id"
        for value in ("trace-1", "a" * 1024, "b" * 1025, "a\tb", None):
            with self.subTest(value=value and len(value)):
                headers = {key: value} if value else {}
                _, result = self.check(200, "GET", "/item", **headers)
                self.assertEqual(result[key], value if value in ("trace-1", "a" * 1024) else None)
                self.assertIsNotNone(result["x-ms-request-id"])
        _, result = self.check(404, "GET", "/missing", **{key: "trace-2"})
        self.assertEqual(result[key], "trace-2")

    def test_resume_legacy_marker(self):
        for name in ("~a", "~b"):
            self.check(201, "PUT", "/" + name, b"x")
        page = "?restype=container&comp=list&maxresults=1&marker=~a"
        result = ET.fromstring(self.check(200, "GET", page)[0])
        self.assertEqual(result.findtext("Blobs/Blob/Name"), "~b")

    def test_xml_noncharacters_and_markers(self):
        names = ["a% +&/é\ufffe", "b\uffff", "item", "~literal%20"]
        for name in names + ["~z"]:
            if name != "item":
                self.check(201, "PUT", "/" + urllib.parse.quote(name), b"x")
        listing = "?restype=container&comp=list&maxresults=1"
        marker = ""
        for name in names + ["~z"]:
            xml = ET.fromstring(self.check(200, "GET", listing + marker)[0])
            node = xml.find("Blobs/Blob/Name")
            if name in names[:2]:
                self.assertEqual(node.get("Encoded"), "true")
                self.assertEqual(urllib.parse.unquote(node.text), name)
            else:
                self.assertIsNone(node.get("Encoded"))
                self.assertEqual(node.text, name)
            marker = "&marker=" + urllib.parse.quote(xml.findtext("NextMarker"), safe="")
        self.assertEqual(marker, "&marker=")
        prefix = urllib.parse.quote(names[0])
        xml = ET.fromstring(self.check(200, "GET", listing + "&prefix=" + prefix)[0])
        self.assertEqual(urllib.parse.unquote(xml.findtext("Blobs/Blob/Name")), names[0])

    def test_if_match_delete(self):
        self.check(501, "DELETE", "?restype=container", **{"if-match": "*"})
        for condition in ("{}", "*", '"other,tag", {}'):
            _, old = self.check(200, "HEAD", "/item")
            _, new = self.check(201, "PUT", "/item", b"replacement")
            self.check(412, "DELETE", "/item", **{"if-match": old["ETag"]})
            data, current = self.check(200, "GET", "/item")
            self.assertEqual((data, current["ETag"]), (b"replacement", new["ETag"]))
            match = {"if-match": condition.format(current["ETag"])}
            self.check(202, "DELETE", "/item", **match)
            self.check(404, "GET", "/item")
            self.check(404, "DELETE", "/item", **match)
            self.check(201, "PUT", "/item", b"original")

    def test_delete_conditions(self):
        for key, value in [("x-ms-delete-snapshots", "only"),
                           ("x-ms-if-tags", '"env" = \'dev\'')]:
            with self.subTest(key=key):
                self.check(501, "DELETE", "/item", **{key: value})
                self.assertEqual(self.check(200, "GET", "/item")[0], b"original")
        self.check(202, "DELETE", "/item")
        self.check(404, "GET", "/item")

    def test_checksums(self):
        md5 = "XUFAKrxLKna5cZ2REBfFkg=="  # hello
        self.check(201, "PUT", "/item", b"hello", **{"content-md5": md5})
        cases = [
            ({"content-md5": md5}, 400, "Md5Mismatch"),
            ({"x-ms-blob-content-md5": md5}, 400, "Md5Mismatch"),
            ({"content-md5": "invalid"}, 400, "InvalidMd5"),
            ({"x-ms-content-crc64": "AAAA", "content-md5": md5}, 400, "InvalidHeaderValue"),
            ({"x-ms-content-crc64": "AAAA"}, 501, "NotImplemented"),
        ]
        for headers, status, code in cases:
            with self.subTest(headers=headers):
                body, result = self.check(status, "PUT", "/item", b"bad", **headers)
                self.assertEqual(result["x-ms-error-code"], code)
                self.assertEqual(ET.fromstring(body).findtext("Code"), code)
        self.running.close()
        with server(self.data) as client:
            self.assertEqual(request(client, "GET", "/item")[:2], (200, b"hello"))

    def test_route_error_precedence(self):
        for method, suffix, code in [
            ("DELETE", "/", "BlobNotFound"),
            ("GET", "x/", "ContainerNotFound"),
            ("DELETE", "x/", "ContainerNotFound"),
            ("POST", "x?restype=container", "ContainerNotFound"),
        ]:
            with self.subTest(method=method, suffix=suffix):
                _, headers = self.check(404, method, suffix)
                self.assertEqual(headers["x-ms-error-code"], code)
        _, headers = self.check(400, "GET", "/%00", **{"if-match": '"old"'})
        self.assertEqual(headers["x-ms-error-code"], "InvalidResourceName")

    def test_routes_and_escaping(self):
        name = 'dir/a<&>"é'
        suffix = "/" + urllib.parse.quote(name)
        self.check(201, "PUT", suffix, b"nested")
        self.assertEqual(self.check(200, "GET", suffix)[0], b"nested")
        listing = "?restype=container&comp=list&prefix="
        result = ET.fromstring(self.check(200, "GET", listing + urllib.parse.quote(name))[0])
        self.assertEqual(result.findtext("Prefix"), name)
        self.assertEqual(result.findtext("Blobs/Blob/Name"), name)
        self.check(501, "DELETE", suffix + "?restype=container")
        self.assertEqual(self.check(200, "GET", suffix)[0], b"nested")
        self.check(400, "GET", listing + "%01")

    def test_pagination(self):
        listing = "?restype=container&comp=list&maxresults="
        self.check(400, "GET", listing + "0")
        self.check(201, "PUT", "/a%26b")
        for limit in (5000, 5001):
            xml = ET.fromstring(self.check(200, "GET", listing + str(limit))[0])
            self.assertEqual(xml.findtext("MaxResults"), "5000")
            self.assertEqual([n.text for n in xml.findall("Blobs/Blob/Name")], ["a&b", "item"])
        first = ET.fromstring(self.check(200, "GET", listing + "1")[0])
        marker = urllib.parse.quote(first.findtext("NextMarker"), safe="")
        second = ET.fromstring(self.check(200, "GET", listing + "1&marker=" + marker)[0])
        self.assertEqual(second.findtext("Blobs/Blob/Name"), "item")
        self.assertFalse(second.findtext("NextMarker"))

    def test_ranges_and_properties(self):
        body, props = self.check(200, "HEAD", "/item")
        self.assertEqual((body, props["Content-Length"]), (b"", "8"))
        for spec, expected in [("bytes=1-2", b"ri"), ("bytes=1-", b"riginal"),
                               ("bytes=1-99", b"riginal")]:
            body, headers = self.check(206, "GET", "/item", range=spec)
            self.assertEqual(body, expected)
            self.assertEqual(headers["Content-Range"], f"bytes 1-{len(expected)}/8")
            self.assertEqual(headers["ETag"], props["ETag"])
        for spec in ("bytes=8-", "bytes=5-3"):
            _, headers = self.check(416, "GET", "/item", range=spec)
            self.assertEqual(headers["x-ms-error-code"], "InvalidRange")
        self.check(201, "PUT", "/empty")
        self.assertEqual(self.check(200, "GET", "/empty")[0], b"")
        self.check(416, "GET", "/empty", range="bytes=0-")
        self.check(400, "GET", "/item", range="bytes=-")

    def test_stored_properties(self):
        payload = b"hello"
        props = {"Content-Type": "text/plain", "Content-Encoding": "identity",
                 "Content-Language": "es", "Content-Disposition": 'attachment; filename="a&b"',
                 "Cache-Control": "private", "Content-MD5": "XUFAKrxLKna5cZ2REBfFkg=="}
        headers = {"x-ms-blob-" + k.lower(): v for k, v in props.items()}
        headers["content-type"] = "application/octet-stream"
        self.check(201, "PUT", "/item", payload, **headers)
        self.running.close()
        with server(self.data) as client:
            self.client = client
            for method in ("HEAD", "GET"):
                body, result = self.check(200, method, "/item")
                self.assertEqual(body, payload if method == "GET" else b"")
                self.assertEqual({k: result[k] for k in props}, props)
            xml = ET.fromstring(self.check(200, "GET", "?restype=container&comp=list")[0])
            for k, value in props.items():
                self.assertEqual(xml.findtext("Blobs/Blob/Properties/" + k), value)
            self.check(201, "PUT", "/item", b"", **{"content-language": "en"})
            _, result = self.check(200, "HEAD", "/item")
            self.assertEqual(result["Content-Language"], "en")
            self.assertEqual(result["Content-MD5"], "1B2M2Y8AsgTpgAmY7PhCfg==")
            for name in ("Cache-Control", "Content-Disposition", "Content-Encoding"):
                self.assertNotIn(name, result)

    def test_range_md5(self):
        flag = {"x-ms-range-get-content-md5": "true"}
        self.check(400, "GET", "/item", **flag)
        self.check(400, "GET", "/item", range="bytes=0-1", **flag,
                   **{"x-ms-range-get-content-crc64": "true"})
        half = LIMIT // 2
        payload = b"a" * half + b"b"
        _, uploaded = self.check(201, "PUT", "/item", payload)
        self.check(400, "GET", "/item", range=f"bytes=0-{half}", **flag)
        for name, spec in (("range", f"bytes=0-{half-1}"), ("x-ms-range", f"bytes={half}-")):
            body, result = self.check(206, "GET", "/item", **{name: spec}, **flag)
            expected = base64.b64encode(hashlib.md5(body).digest()).decode()
            self.assertEqual(result["Content-MD5"], expected)
            self.assertEqual(result["x-ms-blob-content-md5"], uploaded["Content-MD5"])
        _, plain = self.check(206, "GET", "/item", range="bytes=0-1")
        self.assertNotIn("Content-MD5", plain)
        self.assertEqual(plain["x-ms-blob-content-md5"], uploaded["Content-MD5"])

    def test_binary_range(self):
        data = bytes(range(256)) * 2
        _, uploaded = self.check(201, "PUT", "/item", data)
        body, result = self.check(206, "GET", "/item", **{"x-ms-range": "bytes=255-257"})
        self.assertEqual(body, b"\xff\x00\x01")
        self.assertEqual(result["Content-Range"], "bytes 255-257/512")
        self.assertEqual(result["ETag"], uploaded["ETag"])

    def test_size_limit(self):
        exact = b"z" * LIMIT
        self.check(201, "PUT", "/item", exact)
        self.check(413, "PUT", "/item", exact + b"!")
        self.assertEqual(self.check(200, "GET", "/item")[0], exact)

    def pending_upload(self, stack, name):
        return pending_request(stack, self.client, "PUT", name, b"x")

    def test_recreated_container(self):
        with ExitStack() as held:
            old = self.pending_upload(held, "/item")
            self.check(202, "DELETE", "?restype=container")
            self.check(201, "PUT", "?restype=container")
            _, new = self.check(201, "PUT", "/item", b"replacement")
            old.send(b"x")
            rejected = old.getresponse()
            self.assertEqual(rejected.status, 404)
            self.assertEqual(rejected.headers["x-ms-error-code"], "ContainerNotFound")
            body, stored = self.check(200, "GET", "/item")
            self.assertEqual((body, stored["ETag"]), (b"replacement", new["ETag"]))

    def test_receive_timeout(self):
        with ExitStack() as held:
            pending = [self.pending_upload(held, "/item") for _ in range(4)]
            for conn in pending:
                response = conn.getresponse()
                self.assertEqual(response.status, 408)
                self.assertEqual(response.headers["x-ms-error-code"], "OperationTimedOut")
            self.assertEqual(self.check(200, "GET", "/item")[0], b"original")
            self.check(201, "PUT", "/item", b"ready")

    def test_buffer_limit(self):
        with ExitStack() as held:
            pending = [self.pending_upload(held, f"/busy{n}") for n in range(4)]
            self.check(503, "PUT", "/item", b"busy")
            self.assertEqual(self.check(200, "GET", "/item")[0], b"original")
            for conn in pending:
                conn.send(b"x")
                self.assertEqual(conn.getresponse().status, 201)
        self.check(201, "PUT", "/item", b"ready")


def prepare_layout(directory, layout):
    # The control shares the migrated layout but never executes ALTER TABLE.
    if layout == "fresh":
        return
    extra = ", encoding TEXT, language TEXT, disposition TEXT, cache_control TEXT, md5 TEXT"
    columns = extra if layout == "control" else ""
    with closing(sqlite3.connect(os.path.join(directory, "blob.sqlite"))) as db:
        db.executescript(f"""
            CREATE TABLE containers (
                name TEXT PRIMARY KEY, modified TEXT NOT NULL, etag TEXT NOT NULL
            );
            CREATE TABLE blobs (
                container TEXT NOT NULL REFERENCES containers(name) ON DELETE CASCADE,
                name TEXT NOT NULL, modified TEXT NOT NULL, etag TEXT NOT NULL,
                mime TEXT NOT NULL, data BLOB NOT NULL{columns}, PRIMARY KEY(container, name)
            );
        """)


def benchmark(layout="fresh"):
    with tempfile.TemporaryDirectory() as directory, ExitStack() as stack:
        prepare_layout(directory, layout)
        client = stack.enter_context(server(directory))
        with closing(sqlite3.connect(os.path.join(directory, "blob.sqlite"))) as db:
            columns = [r[1] for r in db.execute("PRAGMA table_info(blobs)")]
            print(f"layout={layout} data_index={columns.index('data')} md5_index={columns.index('md5')}")
        if request(client, "PUT", "?restype=container")[0] != 201:
            raise RuntimeError("Container setup failed")
        for size in (1, LIMIT):
            if request(client, "PUT", "/item", b"x" * size)[0] != 201:
                raise RuntimeError("Upload failed")
            for method, headers in [("HEAD", {}), ("GET", {"range": "bytes=0-0"})]:
                samples = []
                for _ in range(33):
                    start = time.perf_counter_ns()
                    status, body, result = request(client, method, "/item", **headers)
                    samples.append((time.perf_counter_ns() - start) / 1e6)
                    if method == "HEAD":
                        ok = status == 200 and not body and int(result["Content-Length"]) == size
                    else:
                        ok = status == 206 and body == b"x" and result["Content-Range"] == f"bytes 0-0/{size}"
                    if not ok:
                        raise RuntimeError("Invalid benchmark response")
                print(f"{method} size={size} median_ms={statistics.median(samples[3:]):.3f}")


if __name__ == "__main__":
    if sys.argv[1:] == ["--bench"]:
        benchmark()
    elif sys.argv[1:] == ["--bench-layouts"]:
        for layout in ("fresh", "legacy", "control"):
            benchmark(layout)
    else:
        unittest.main()
