"""Shared checks for the three Python Storage SDK clients."""
from concurrent.futures import ThreadPoolExecutor
from threading import Barrier

from azure.core.exceptions import HttpResponseError
from azure.core.pipeline.transport import RequestsTransport
from rest import server


class Trace(RequestsTransport):
    def __init__(self):
        super().__init__()
        self.statuses = []

    def send(self, *args, **kwargs):
        response = super().send(*args, **kwargs)
        self.statuses.append(response.status_code)
        return response


def check_retry(service, client, create):
    with server(None, queue=service == "queue", table=service == "table",
                extra=(f"--fail-{service}", "4")) as endpoint:
        for retries, expected in [(0, [503]), (1, [503, 503]), (1, [503, 201])]:
            trace = Trace()
            with client(endpoint.port, transport=trace, retry_total=retries, initial_backoff=0,
                        increment_base=0, random_jitter_range=0) as sdk:
                try:
                    create(sdk)
                except HttpResponseError as error:
                    if error.status_code != 503 or expected[-1] != 503:
                        raise
                else:
                    assert expected[-1] == 201, "Expected ServerBusy"
            assert trace.statuses == expected, (trace.statuses, expected)


def race(operation):
    """Require one winner; operations return None only for the expected loser."""
    ready = Barrier(2)

    def attempt(value):
        ready.wait(timeout=5)
        return operation(value)

    with ThreadPoolExecutor(2) as pool:
        winners = [value for value in pool.map(attempt, [1, 2]) if value is not None]
    assert len(winners) == 1, f"Expected one winner, got {len(winners)}"
    return winners[0]
