# Blob stability checks

Run from `backend/` with Python 3.11+ (standard library only). No subscription, credentials or
running emulator are needed. Each run starts the debug executable with a temporary database
and a kernel-assigned port. Use `AZEMU_BIN` to select a different executable.

```sh
cargo build --locked
python3 tests/rest.py -v
python3 tests/rest.py --bench
```

The signed requests exercise snapshot and conditional delete rejection, checksum errors and
restart persistence, page limits and markers, byte ranges, empty objects, the 8 MiB boundary
and admission under four concurrent uploads. See [SDK checks](../README.md#reproduce-checks)
for the separate client scenarios.

The connection tests send a 64 KiB upload to a missing container, then create it with the same HTTP client. The 404 must signal `Connection: close` and the next request must succeed without manual intervention. A successful upload and a fully read upload with an invalid checksum must preserve the socket and the last valid data.

## Contract and resource limits

- Blob GET (including ranges), HEAD and DELETE accept `If-Match` with the current ETag, a
  comma-separated list of ETags or `*` for an existing blob. A stale ETag returns
  412 ConditionNotMet. DELETE checks the matched version in the SQL predicate, so a
  concurrent replacement survives. A missing blob returns 404. Without a condition,
  DELETE still removes the current blob. PUT and container operations reject `If-Match`.
- Put Blob requires Content-Length. Missing length returns 411 MissingContentLengthHeader
  without overwriting an existing object; a declared zero intentionally writes an empty blob.
- XML listings percent-encode names containing U+FFFE or U+FFFF with Encoded="true".
  Pass NextMarker back as an opaque query value, not as a decoded blob name.
- Responses echo x-ms-client-request-id for 1–1,024 printable ASCII bytes. The service
  generates its own x-ms-request-id independently.

- Snapshot and tag conditions are not implemented. The emulator rejects them with 501 rather
  than treating a restricted deletion as an unrestricted one.
- For BlockBlob uploads, malformed MD5 yields 400 InvalidMd5 and a mismatch yields 400
  Md5Mismatch. The blob-specific MD5 takes precedence. CRC64 alone returns 501; combining
  transport MD5 and CRC64 returns 400. MD5 is a transport checksum, not authentication.
- New PUTs retain content type, encoding, language, disposition, cache control and MD5
  for HEAD, GET and list. Overwriting resets omitted optional properties. The first start
  upgrades earlier v0.1 databases transactionally. Existing blobs retain bytes, MIME and ETag;
  unavailable properties (including old checksums) stay absent until re-uploaded.
- For a single GET range, x-ms-blob-content-md5 carries the stored whole-object digest when
  available. Request x-ms-range-get-content-md5: true to also return Content-MD5 for the
  bytes delivered (up to 4 MiB). Missing range or a larger result returns 400.
- A positive page size above 5,000 is capped. Zero and negative values return 400.
- Four uploads can buffer bodies at once. A fifth returns 503 ServerBusy until a slot frees.
  Four 8 MiB payloads are not a bound on process RSS: SQLite, sockets, reads and copies also
  consume memory. The body must arrive within five seconds of admission. Timeout returns 408 OperationTimedOut and releases the slot.
- An upload checks the container generation inside its final SQLite write. A container deleted and recreated during reception is a different resource; the original upload gets 404 ContainerNotFound.
- HEAD requests select metadata and length. Single-range reads project only the requested
  bytes into Rust using SQLite substr. This is not streaming or a guarantee of constant disk I/O.

## Reference run

Local macOS arm64 debug builds, one HTTP connection per run. For each cell discard three
warm-ups and take the median of 30 signed requests, including signing and reading the response.
The probe checks response status, length or range and returned bytes before reporting.
Compare on the same host and build profile. These results are observations, not CI thresholds.

| Operation | Blob size | Before (57f15c4) | Stabilized |
| --- | ---: | ---: | ---: |
| HEAD | 1 B | 0.347 ms | 0.332 ms |
| HEAD | 8 MiB | 3.835 ms | 0.340 ms |
| GET bytes=0-0 | 1 B | 0.456 ms | 0.413 ms |
| GET bytes=0-0 | 8 MiB | 3.800 ms | 2.460 ms |

The repeatable benchmark covers warm local read latency, not throughput, peak RSS or production
performance. The large-object range result still depends on object size.

## Final v0.1 review run

The same probe on the same machine before and after the HTTP property, range integrity,
container generation, timeout and routing changes:

| Operation | Size | 1b1cced rerun | Final review |
| --- | ---: | ---: | ---: |
| HEAD | 1 B | 0.337 ms | 0.314 ms |
| HEAD | 8 MiB | 0.339 ms | 0.308 ms |
| GET bytes=0-0 | 1 B | 0.439 ms | 0.334 ms |
| GET bytes=0-0 | 8 MiB | 3.180 ms | 2.942 ms |

These warm reads use the default properties without requesting range checksums. The small
latency differences are not a throughput claim. The regression suite separately exercises
delayed uploads, permit recovery, upgrades, XML escaping and the 4 MiB digest boundary.

## Database layout investigation

Run `python3 tests/rest.py --bench-layouts` after the debug build. It creates three disposable
databases, reports the actual column positions after startup, then writes the same fixtures
through the Blob API. The large fixture is written **after** upgrade, not a pre-existing blob.
The control has the upgraded column order from creation, without ALTER TABLE.

| Layout | Payload position | HEAD 8 MiB | GET byte 0 of 8 MiB |
| --- | --- | ---: | ---: |
| Fresh | After properties | 0.330 ms | 3.273 ms |
| Legacy upgraded at startup | Before extra properties | 2.364 ms | 4.712 ms |
| Control without upgrade | Before extra properties | 2.104 ms | 4.582 ms |

Same host, binary, sizes and sampling as above. Reversing the run order gave HEAD medians
of 0.385, 2.317 and 2.111 ms respectively. The slowdown follows the position of the payload,
not the act of upgrading. The 1-byte HEAD medians in both runs were below 0.4 ms.

**v0.1 decision:** keep the additive, non-rewriting upgrade. SQLite appends new columns, so
reading properties after a large payload can be slower even when Rust receives no payload.
Do not copy every blob automatically at startup. For disposable performance fixtures, use a
new empty data directory and reseed it. This does not move or delete the previous database.
