"""Run the shared HTTPS harness once per topic schema."""
import os
import sys

from probe import probe, run


expected = ["python 1", "python 2", "javascript 1", "javascript 2", "dotnet 1", "dotnet 2"]
for schema in ("EventGrid", "CloudEvent"):
    os.environ["PROBE_SCHEMA"] = schema
    received = probe(sys.argv[1], run)
    if received != expected:
        raise AssertionError(f"{schema}: expected {expected}, received {received}")
    print(f"{schema}: server confirmed single and batch for each SDK")
