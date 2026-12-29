"""Signed Queue HTTP checks; no SDK required."""
import http.client
import sqlite3
import tempfile
import time
import unittest
import xml.etree.ElementTree as ET
from concurrent.futures import ThreadPoolExecutor

from contextlib import ExitStack, closing
from pathlib import Path

from queue_bench import seed
from rest import pending_request, request, server

BODY = b"<QueueMessage><MessageText>a &amp; b</MessageText></QueueMessage>"


class QueueTests(unittest.TestCase):
    def setUp(self):
        self.directory = self.enterContext(tempfile.TemporaryDirectory())
        self.client = self.enterContext(server(self.directory, queue=True))
        self.check(201, "PUT", "")

    def check(self, status, method, path, data=b""):
        actual, body, headers = request(self.client, method, path, data)
        self.assertEqual(actual, status, body)
        self.assertIn("x-ms-request-id", headers)
        if body:
            return ET.fromstring(body)

    def test_connection_after_early_rejection(self):
        body = BODY.replace(b"a &amp; b", b"x" * 65536)
        self.check(204, "DELETE", "")
        status, _, headers = request(self.client, "POST", "/messages", body)
        self.assertEqual(status, 404)
        self.assertEqual(headers["x-ms-error-code"], "QueueNotFound")
        self.check(201, "PUT", "")  # The HTTP client must reconnect automatically.
        self.assertEqual(headers["Connection"], "close")
        self.assertEqual(len(self.check(200, "GET", "/messages?peekonly=true")), 0)

    def test_consumed_body_keeps_connection(self):
        sock = self.client.sock
        self.check(201, "POST", "/messages", BODY)
        self.check(400, "POST", "/messages", b"<bad/>")
        self.assertEqual(len(self.check(200, "GET", "/messages?peekonly=true")), 1)
        self.assertIs(self.client.sock, sock)

    def test_send_cannot_cross_queue_recreation(self):
        with ExitStack() as held:
            old = pending_request(held, self.client, "POST", "/messages", BODY)
            self.check(204, "DELETE", "")
            self.check(201, "PUT", "")
            fresh = self.check(201, "POST", "/messages", BODY)[0]
            old.send(BODY)
            rejected = old.getresponse()
            self.assertEqual(rejected.status, 404)
            self.assertEqual(rejected.headers["x-ms-error-code"], "QueueNotFound")
            rejected.read()
        peek = self.check(200, "GET", "/messages?peekonly=true&numofmessages=2")
        self.assertEqual([m.findtext("MessageId") for m in peek], [fresh.findtext("MessageId")])

    def test_duplicate_create_keeps_pending_send(self):
        with ExitStack() as held:
            pending = pending_request(held, self.client, "POST", "/messages", BODY)
            self.check(204, "PUT", "")
            pending.send(BODY)
            response = pending.getresponse()
            self.assertEqual(response.status, 201)
            sent = ET.fromstring(response.read())[0]
        received = self.check(200, "GET", "/messages")[0]
        self.assertEqual(received.findtext("MessageId"), sent.findtext("MessageId"))

    def test_upgrade_preserves_live_receipt(self):
        with tempfile.TemporaryDirectory() as directory:
            with server(directory, queue=True) as client:
                self.assertEqual(request(client, "PUT", "")[0], 201)
                status, body, _ = request(client, "POST", "/messages", BODY)
                self.assertEqual(status, 201)
                sent = ET.fromstring(body)[0]
            with closing(sqlite3.connect(Path(directory) / "blob.sqlite")) as db:
                db.executescript("""
                    ALTER TABLE queues DROP COLUMN generation;
                    DROP INDEX queue_expiry;
                    CREATE INDEX messages_expiry ON messages(expires);
                """)
            with server(directory, queue=True) as client:
                status, body, _ = request(client, "GET", "/messages?peekonly=true")
                self.assertEqual(status, 200)
                self.assertEqual(ET.fromstring(body)[0].findtext("MessageText"), "a & b")
                path = "/messages/" + sent.findtext("MessageId") + "?popreceipt=" + sent.findtext("PopReceipt")
                self.assertEqual(request(client, "DELETE", path)[0], 204)
                self.assertEqual(request(client, "POST", "/messages", BODY)[0], 201)

    def test_expiry_is_local_and_bounded(self):
        self.assertEqual(request(self.client, "PUT", "", resource="bulk")[0], 201)
        self.check(201, "POST", "/messages", BODY)
        with closing(sqlite3.connect(Path(self.directory) / "blob.sqlite")) as db:
            seed(db, "bulk", 10)
            seed(db, "docs", 500)
            def remaining(name):
                return db.execute("SELECT count(*) FROM messages WHERE queue=? AND expires=1",
                                  (name,)).fetchone()[0]

            peek = self.check(200, "GET", "/messages?peekonly=true&numofmessages=32")
            self.assertEqual([m.findtext("MessageText") for m in peek], ["a & b"])
            self.assertEqual(remaining("bulk"), 10)
            self.assertEqual(remaining("docs"), 436)
            path = "/messages/docs-499?popreceipt=old"
            self.check(404, "PUT", path + "&visibilitytimeout=0", BODY)
            self.check(404, "DELETE", path)
            self.assertEqual(remaining("docs"), 436)
            received = self.check(200, "GET", "/messages?numofmessages=32")
            self.assertEqual([m.findtext("MessageText") for m in received], ["a & b"])
            self.assertEqual(remaining("docs"), 372)

    def test_message_size(self):
        def xml(text):
            return BODY.replace(b"a &amp; b", text)
        limit = 64 * 1024
        sent = self.check(201, "POST", "/messages", xml(b"x" * limit))[0]
        path = ("/messages/" + sent.findtext("MessageId") + "?popreceipt="
                + sent.findtext("PopReceipt") + "&visibilitytimeout=0")
        self.check(204, "PUT", path, xml(b"&amp;" * limit))
        peek = self.check(200, "GET", "/messages?peekonly=true")[0]
        self.assertEqual(peek.findtext("MessageText"), "&" * limit)

    def test_oversize_preserves_message(self):
        sent = self.check(201, "POST", "/messages", BODY)[0]
        path = "/messages/" + sent.findtext("MessageId") + "?popreceipt=" + sent.findtext("PopReceipt")
        oversized = BODY.replace(b"a &amp; b", "é".encode() * 32768 + b"x")
        for method, suffix in [("POST", "/messages"), ("PUT", path + "&visibilitytimeout=0")]:
            error = self.check(400, method, suffix, oversized)
            self.assertEqual(error.findtext("Code"), "MessageTooLarge")
        self.check(413, "POST", "/messages", b"x" * (385 * 1024 + 1))
        peek = self.check(200, "GET", "/messages?peekonly=true&numofmessages=2")
        self.assertEqual([m.findtext("MessageText") for m in peek], ["a & b"])
        self.check(204, "DELETE", path)

    def test_list(self):
        for name in ("docs-z", "other", "docs-a"):
            self.assertEqual(request(self.client, "PUT", "", resource=name)[0], 201)
        def page(marker=""):
            path = "?comp=list&prefix=docs-&maxresults=1" + marker
            status, body, _ = request(self.client, "GET", path, resource="")
            self.assertEqual(status, 200, body)
            root = ET.fromstring(body)
            return [n.text for n in root.findall("Queues/Queue/Name")], root.findtext("NextMarker")
        names, marker = page()
        self.assertEqual(names, ["docs-a"])
        self.assertTrue(marker)
        self.assertEqual(page("&marker=" + marker), (["docs-z"], ""))
        self.assertEqual(request(self.client, "GET", "?comp=list&maxresults=0", resource="")[0], 400)

    def test_update(self):
        self.check(201, "POST", "/messages?messagettl=60", BODY)
        received = self.check(200, "GET", "/messages")[0]
        path = "/messages/" + received.findtext("MessageId") + "?popreceipt="
        old = path + received.findtext("PopReceipt")
        self.check(400, "PUT", old + "&visibilitytimeout=120")
        self.check(400, "PUT", old + "&visibilitytimeout=0", b"<bad/>")
        status, _, headers = request(self.client, "PUT", old + "&visibilitytimeout=10",
                                     BODY.replace(b"a &amp; b", b"updated"))
        self.assertEqual(status, 204)
        self.assertTrue(headers["x-ms-time-next-visible"])
        self.assertEqual(len(self.check(200, "GET", "/messages?peekonly=true")), 0)
        self.check(400, "PUT", old + "&visibilitytimeout=0", BODY)
        self.check(400, "DELETE", old)
        self.check(204, "PUT", path + headers["x-ms-popreceipt"] + "&visibilitytimeout=0")
        result = self.check(200, "GET", "/messages?peekonly=true")[0]
        self.assertEqual(result.findtext("MessageText"), "updated")
        self.assertEqual(result.findtext("DequeueCount"), "1")
        self.assertEqual(result.findtext("ExpirationTime"), received.findtext("ExpirationTime"))

    def test_competing_updates(self):
        posted = self.check(201, "POST", "/messages", BODY)[0]
        path = ("/messages/" + posted.findtext("MessageId") + "?popreceipt="
                + posted.findtext("PopReceipt") + "&visibilitytimeout=0")

        def update(text):
            client = http.client.HTTPConnection("127.0.0.1", self.client.port, timeout=5)
            try:
                status, _, _ = request(client, "PUT", path, BODY.replace(b"a &amp; b", text))
                return status, text.decode()
            finally:
                client.close()

        with ThreadPoolExecutor(2) as pool:
            results = sorted(pool.map(update, [b"first", b"second"]))
        self.assertEqual([status for status, _ in results], [204, 400])
        self.assertEqual(self.check(200, "GET", "/messages")[0].findtext("MessageText"), results[0][1])

    def test_clear(self):
        self.assertEqual(request(self.client, "PUT", "", resource="other")[0], 201)
        self.assertEqual(request(self.client, "POST", "/messages", BODY, resource="other")[0], 201)
        self.check(201, "POST", "/messages", BODY)
        hidden = self.check(200, "GET", "/messages")[0]
        self.check(201, "POST", "/messages", BODY)
        self.check(501, "DELETE", "/messages?popreceipt=bad")
        self.assertEqual(len(self.check(200, "GET", "/messages?peekonly=true")), 1)
        self.check(204, "DELETE", "/messages")
        self.check(204, "DELETE", "/messages")
        self.assertEqual(len(self.check(200, "GET", "/messages")), 0)
        status, body, _ = request(self.client, "GET", "/messages", resource="other")
        self.assertEqual(status, 200)
        self.assertEqual(ET.fromstring(body)[0].findtext("MessageText"), "a & b")
        self.check(404, "DELETE", "/messages/" + hidden.findtext("MessageId")
                   + "?popreceipt=" + hidden.findtext("PopReceipt"))
        self.check(204, "DELETE", "")
        self.check(404, "DELETE", "/messages")

    def test_lifecycle(self):
        self.check(204, "PUT", "")
        posted = self.check(201, "POST", "/messages", BODY)[0]
        path = "/messages/" + posted.findtext("MessageId") + "?popreceipt="
        peek = self.check(200, "GET", "/messages?peekonly=true")[0]
        self.assertEqual(peek.findtext("MessageText"), "a & b")
        self.assertEqual(peek.findtext("DequeueCount"), "0")
        self.assertIsNone(peek.find("PopReceipt"))
        first = self.check(200, "GET", "/messages?visibilitytimeout=1")[0]
        self.assertEqual(len(self.check(200, "GET", "/messages")), 0)
        time.sleep(1.1)
        second = self.check(200, "GET", "/messages")[0]
        self.assertEqual(second.findtext("DequeueCount"), "2")
        self.check(400, "DELETE", path + first.findtext("PopReceipt"))
        self.check(204, "DELETE", path + second.findtext("PopReceipt"))
        self.check(404, "DELETE", path + second.findtext("PopReceipt"))
        self.check(204, "DELETE", "")
        self.check(404, "GET", "/messages")

    def test_delay_expiry_and_queue_deletion(self):
        self.check(201, "POST", "/messages?messagettl=1", BODY)
        delayed = self.check(201, "POST", "/messages?visibilitytimeout=1", BODY)[0]
        self.assertEqual(len(self.check(200, "GET", "/messages?peekonly=true&numofmessages=2")), 1)
        time.sleep(1.1)
        remaining = self.check(200, "GET", "/messages?numofmessages=2")
        self.assertEqual([m.findtext("MessageId") for m in remaining], [delayed.findtext("MessageId")])
        self.check(201, "POST", "/messages", BODY)
        self.check(204, "DELETE", "")
        self.check(201, "PUT", "")
        self.assertEqual(len(self.check(200, "GET", "/messages")), 0)

    def test_carriage_return_survives_xml_parsing(self):
        self.check(201, "POST", "/messages", BODY.replace(b"a &amp; b", b"d&#13;e"))
        for suffix in ("?peekonly=true", ""):
            message = self.check(200, "GET", "/messages" + suffix)[0]
            self.assertEqual(message.findtext("MessageText"), "d\re")

    def test_one_claim(self):
        self.check(201, "POST", "/messages", BODY)

        def receive(_):
            client = http.client.HTTPConnection("127.0.0.1", self.client.port, timeout=5)
            try:
                status, body, _ = request(client, "GET", "/messages")
                self.assertEqual(status, 200)
                return len(ET.fromstring(body))
            finally:
                client.close()

        with ThreadPoolExecutor(2) as pool:
            self.assertEqual(sorted(pool.map(receive, range(2))), [0, 1])

    def test_rejected_operations_preserve_messages(self):
        self.check(400, "POST", "/messages", b"<bad/>")
        self.check(201, "POST", "/messages", BODY)
        self.check(400, "GET", "/messages?numofmessages=33")
        self.check(501, "DELETE", "?comp=metadata")
        self.client.request("DELETE", "/devstoreaccount1/docs")
        response = self.client.getresponse()
        response.read()
        self.assertEqual(response.status, 403)
        self.assertEqual(len(self.check(200, "GET", "/messages")), 1)


if __name__ == "__main__":
    unittest.main()
