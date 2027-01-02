"""Subscribes to a DDS device with Eclipse Cyclone DDS.

cargo build -p fieldmock-cli
uv run -q --no-project --python 3.13 --with cyclonedds==11.1.1 python tests/interop/dds.py target/debug/fieldmock

Both sides use only the loopback interface and an unusual domain, so nothing is announced on the network.
"""

import math
import os
import random
import sys
import time

DOMAIN = random.randrange(100, 150)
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
    from cyclonedds.sub import DataReader
    from cyclonedds.topic import Topic
    from cyclonedds.util import duration
except ImportError as error:
    print(f"skipped: cyclonedds is not available ({error})")
    sys.exit(0)

from simulator import simulator


@dataclass
class Point(IdlStruct, typename="FieldMock::Point"):
    name: str
    value: float
    text: str
    timestamp: int64


def fixed(value):
    return {"kind": "fixed", "value": value}


POINTS = [
    {"name": "Temperature", "at": "plant/line1/temperature", "type": "int16", "scale": 0.1, "source": fixed(21.5)},
    {"name": "Label", "at": "plant/line1/label", "type": "string", "length": 8, "source": fixed("pump")},
    {"name": "Count", "at": "plant/line1/count", "type": "float64", "source": {"kind": "counter", "min": 0, "max": 1000, "step": 1}},
]


def main():
    options = {"domain": DOMAIN, "intervalMs": 200, "network": "127.0.0.1"}
    device = {"id": "d1", "name": "Plant", "map": "m", "protocol": "dds", "host": "127.0.0.1", "port": 7400, "options": options}
    qos = Qos(Policy.Reliability.Reliable(duration(seconds=1)), Policy.Durability.TransientLocal, Policy.History.KeepLast(100))
    participant = DomainParticipant(DOMAIN)
    readers = {point["name"]: DataReader(participant, Topic(participant, point["at"], Point), qos=qos) for point in POINTS}
    seen = {name: [] for name in readers}
    with simulator([{"id": "m", "name": "M", "family": "dds", "points": POINTS}], [device]):
        until = time.monotonic() + 30
        while time.monotonic() < until and not all(len(samples) >= 5 for samples in seen.values()):
            for name, reader in readers.items():
                seen[name] += [sample for sample in reader.take(100) if isinstance(sample, Point)]
            time.sleep(0.1)
    counts = {name: len(samples) for name, samples in seen.items()}
    assert min(counts.values()) >= 5, counts
    assert {(sample.name, sample.value, sample.text) for sample in seen["Temperature"]} == {("Temperature", 21.5, "21.5")}
    assert all(math.isnan(sample.value) and sample.text == "pump" for sample in seen["Label"])
    values = [sample.value for sample in seen["Count"]]
    assert values == sorted(values) and values[0] < values[-1], values
    assert abs(seen["Count"][-1].timestamp / 1000 - time.time()) < 30
    print("dds: Cyclone DDS discovered the topics and received", counts)


main()
