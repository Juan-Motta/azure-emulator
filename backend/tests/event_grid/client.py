"""Event Grid Basic publication and negative REST cases on loopback."""
import json
import os
import sys

import requests
from azure.core.credentials import AzureKeyCredential
from azure.core.exceptions import HttpResponseError
from azure.core.messaging import CloudEvent
from azure.eventgrid import EventGridEvent, EventGridPublisherClient

url = f"https://127.0.0.1:{int(sys.argv[1])}/api/events"
schema = os.environ["PROBE_SCHEMA"]


def event(n):
    if schema == "CloudEvent":
        return CloudEvent(source="/orders", type="Order.Created", data={"sdk": "python", "n": n})
    return EventGridEvent(subject="/orders", event_type="Order.Created", data_version="1",
                          data={"sdk": "python", "n": n})


with EventGridPublisherClient(url, AzureKeyCredential("local-key")) as client:
    client.send(event(1))
    client.send([event(2), event(3)])

with EventGridPublisherClient(url, AzureKeyCredential("wrong")) as client:
    try:
        client.send(event(1))
    except HttpResponseError as error:
        if error.status_code != 401:
            raise
    else:
        raise AssertionError("Invalid key accepted")

if schema == "CloudEvent":
    media = "application/cloudevents-batch+json"
    fields = dict(specversion="1.0", source="/orders", type="Order.Created")
else:
    media = "application/json"
    fields = dict(subject="/orders", eventType="Order.Created", dataVersion="1",
                  eventTime="2026-01-01T00:00:00Z")


version = "api-version=2018-01-01"
overload = "overload=cloudEvent" if schema == "CloudEvent" else "overload=EventGridEvent"


def check(body, status, key="local-key", content_type=media, query=version):
    response = requests.post(
        url, params=query, data=body,
        headers={"Content-Type": content_type, "aeg-sas-key": key}, timeout=5,
        allow_redirects=False,
    )
    if response.status_code != status:
        raise AssertionError((status, response.status_code))


single = json.dumps([dict(fields, id="one", data={"sdk": "rest", "n": 1})])
check(single, 200)
check(single, 200, query=f"{overload}&{version}")
check(single, 200, query=f"{version}&{overload}")
other = "EventGridEvent" if schema == "CloudEvent" else "cloudEvent"
for query in ("", overload, "api-version=invalid", f"{version}&{version}",
              f"{version}&overload={other}", f"{version}&{overload}&{overload}",
              f"{version}&unknown=1"):
    check(single, 400, query=query)
check(single, 401, key=None)
check(single, 400, content_type="text/plain")
check("[", 400)
check("[]", 400)
check(json.dumps([dict(fields, id="two", data={"sdk": "rest", "n": 2}), {}]), 400)
print(f"Python: {schema} single, batch, invalid key and REST checks passed")
