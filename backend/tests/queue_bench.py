"""Local expiry probe. Run from backend; AZEMU_BIN selects the build to compare."""
import sqlite3
import statistics
import tempfile
import time
from contextlib import closing
from pathlib import Path

from rest import request, server


def seed(db, queue, count, expiry=1):
    db.executemany(
        "INSERT INTO messages(id,queue,text,inserted,expires,visible,receipt) VALUES(?,?,?,0,?,0,'old')",
        ((f"{queue}-{i}", queue, "x" * 256, expiry) for i in range(count)),
    )
    db.commit()


def measure(count, expiry, *, same_queue=False):
    with tempfile.TemporaryDirectory() as directory, server(directory, queue=True) as client:
        for name in ("docs", "bulk"):
            assert request(client, "PUT", "", resource=name)[0] == 201
        if same_queue:
            body = b"<QueueMessage><MessageText>live</MessageText></QueueMessage>"
            assert request(client, "POST", "/messages", body)[0] == 201
        with closing(sqlite3.connect(Path(directory) / "blob.sqlite")) as db:
            seed(db, "docs" if same_queue else "bulk", count, expiry)

        def timed(method, path, expected):
            start = time.perf_counter()
            status, data, _ = request(client, method, path)
            elapsed = 1000 * (time.perf_counter() - start)
            assert status == expected, status
            if same_queue and method == "GET":
                assert b"<MessageText>live</MessageText>" in data
            return elapsed

        missing = [timed("DELETE", "/messages/gone?popreceipt=old", 404) for _ in range(2)]
        peeks = [timed("GET", "/messages?peekonly=true", 200) for _ in range(15)]
        if same_queue:
            print(f"same queue {count=} expired, median of 15 peeks: {statistics.median(peeks):.2f} ms")
            return
        print(f"{count=} {expiry=} ms: missing DELETE {missing[0]:.2f}/{missing[1]:.2f}, "
              f"first peek {peeks[0]:.2f}, later median {statistics.median(peeks[1:]):.2f}")


if __name__ == "__main__":
    measure(0, 1)
    measure(20_000, 4_000_000_000_000)
    measure(20_000, 1)
    for backlog in (0, 20_000, 100_000):
        measure(backlog, 1, same_queue=True)
