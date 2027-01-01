"""Reads and commands a bacpypes3 device with FieldMock's own BACnet/IP client.

uv run --no-project --python 3.13 --with bacpypes3==0.2.2 --with pyyaml==6.0.3 python tests/interop/bacnet_client.py target/debug/fieldmock
"""

import asyncio
import socket
import sys

try:
    from bacpypes3.ipv4.app import NormalApplication
    from bacpypes3.local.analog import AnalogInputObject, AnalogOutputObject, AnalogValueObject
    from bacpypes3.local.binary import BinaryOutputObject, BinaryValueObject
    from bacpypes3.local.device import DeviceObject
    from bacpypes3.local.multistate import MultiStateValueObject
    from bacpypes3.pdu import IPv4Address
except ImportError as error:
    print(f"skipped: bacpypes3 is not available ({error})")
    sys.exit(0)

from poller import Poller

POINTS = [
    {"name": "supply", "at": "AI:1", "type": "float32"},
    {"name": "setpoint", "at": "AV:1", "type": "float32"},
    {"name": "valve", "at": "AO:1", "type": "uint16", "scale": 0.1},
    {"name": "fan", "at": "BO:1", "type": "bool"},
    {"name": "enable", "at": "BV:1", "type": "bool"},
    {"name": "mode", "at": "MSV:1", "type": "uint8"},
    {"name": "missing", "at": "AV:99", "type": "float32"},
]


async def main():
    # without its own socket, bacpypes3 on Windows takes every request for a broadcast and does not answer
    line = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    line.bind(("127.0.0.1", 0))
    line.setblocking(False)
    port = line.getsockname()[1]
    device = DeviceObject(objectIdentifier=("device", 77), objectName="AHU", vendorIdentifier=999)
    app = NormalApplication(device, IPv4Address(f"127.0.0.1:{port}"), bind_socket=line)
    commandable = {"relinquishDefault": 0.0}
    objects = {
        "supply": AnalogInputObject(objectIdentifier=("analog-input", 1), objectName="supply", presentValue=12.5),
        "setpoint": AnalogValueObject(objectIdentifier=("analog-value", 1), objectName="setpoint", presentValue=21.5),
        "valve": AnalogOutputObject(objectIdentifier=("analog-output", 1), objectName="valve", presentValue=400.0, **commandable),
        "fan": BinaryOutputObject(objectIdentifier=("binary-output", 1), objectName="fan", presentValue="active", relinquishDefault="inactive"),
        "enable": BinaryValueObject(objectIdentifier=("binary-value", 1), objectName="enable", presentValue="inactive"),
        "mode": MultiStateValueObject(objectIdentifier=("multi-state-value", 1), objectName="mode", presentValue=2, numberOfStates=5),
    }
    for item in objects.values():
        app.add_object(item)
    client = Poller({"family": "bacnet", "points": POINTS}, {"protocol": "bacnet", "port": port})
    first = {name: float(item.presentValue) for name, item in objects.items()}
    print(first)
    await asyncio.to_thread(client.expect, {
        "supply": "12.5", "setpoint": "21.5", "valve": f"{first['valve'] / 10:g}", "fan": "true" if first["fan"] else "false",
        "enable": "false", "mode": "2", "missing": None,
    })  # fmt: skip
    await asyncio.to_thread(client.write, {"setpoint": "-3.25", "valve": "55.5", "fan": "1", "enable": "1", "mode": "4"})
    after = {name: float(item.presentValue) for name, item in objects.items()}
    assert after == {"supply": 12.5, "setpoint": -3.25, "valve": 555, "fan": 1, "enable": 1, "mode": 4}, after
    app.close()


asyncio.run(main())
print("ok")
