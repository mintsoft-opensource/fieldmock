"""Reads topics that Eclipse Cyclone DDS publishes with FieldMock's own DDS client.

uv run --no-project --python 3.13 --with cyclonedds==11.1.1 --with pyyaml==6.0.3 python tests/interop/dds_client.py target/debug/fieldmock

Both sides use only the loopback interface and an unusual domain, so nothing is announced on the network.
"""

import math
import os
import random
import sys
import threading
import time

DOMAIN = random.randrange(150, 200)
os.environ["CYCLONEDDS_URI"] = (
    "<CycloneDDS><Domain><General><Interfaces><NetworkInterface address='127.0.0.1' multicast='true'/></Interfaces>"
    "</General></Domain></CycloneDDS>"
)

try:
    from dataclasses import dataclass

    from cyclonedds.core import Policy, Qos
    from cyclonedds.domain import DomainParticipant
    from cyclonedds.idl import IdlStruct
    from cyclonedds.idl.types import int64
    from cyclonedds.pub import DataWriter
    from cyclonedds.topic import Topic
    from cyclonedds.util import duration
except ImportError as error:
    print(f"skipped: cyclonedds is not available ({error})")
    sys.exit(0)

from poller import Poller


@dataclass
class Point(IdlStruct, typename="FieldMock::Point"):
    name: str
    value: float
    text: str
    timestamp: int64


VALUES = {"plant/speed": (12.5, "12.5"), "plant/total": (float(2**63), str(2**63)), "plant/on": (1.0, "true"), "plant/label": (math.nan, "pump")}
KINDS = {"plant/speed": "float32", "plant/total": "uint64", "plant/on": "bool", "plant/label": "string"}

qos = Qos(Policy.Reliability.Reliable(duration(seconds=1)), Policy.Durability.TransientLocal, Policy.History.KeepLast(1))
participant = DomainParticipant(DOMAIN)
writers = {topic: DataWriter(participant, Topic(participant, topic, Point), qos=qos) for topic in VALUES}
stop = threading.Event()


def publish():
    while not stop.wait(0.2):
        for topic, (value, text) in VALUES.items():
            writers[topic].write(Point(topic, value, text, int(time.time() * 1000)))


thread = threading.Thread(target=publish)
thread.start()
try:
    points = [{"name": topic, "at": topic, "type": kind, **({"length": 8} if kind == "string" else {})} for topic, kind in KINDS.items()]
    options = {"domain": DOMAIN, "intervalMs": 200, "network": "127.0.0.1"}
    client = Poller({"family": "dds", "points": points}, {"protocol": "dds", "port": 7400, "options": options})
    client.expect({topic: text for topic, (_, text) in VALUES.items()})
finally:
    stop.set()
    thread.join()
print("ok")
