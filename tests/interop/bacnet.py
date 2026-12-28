"""Finds, reads and commands a BACnet/IP device with bacpypes3.

cargo build -p fieldmock-cli
uv run --no-project --python 3.13 --with bacpypes3==0.2.2 python tests/interop/bacnet.py target/debug/fieldmock
"""

import asyncio
import socket
import sys

from simulator import free_port, simulator

try:
    from bacpypes3.apdu import AbortPDU, ErrorRejectAbortNack
    from bacpypes3.basetypes import EngineeringUnits
    from bacpypes3.ipv4.app import NormalApplication
    from bacpypes3.local.device import DeviceObject
    from bacpypes3.pdu import Address, IPv4Address
    from bacpypes3.primitivedata import Null, ObjectIdentifier
except ImportError as error:
    print(f"skipped: bacpypes3 is not available ({error})")
    sys.exit(0)


def fixed(name, at, kind, value, **extra):
    return {"name": name, "at": at, "type": kind, "source": {"kind": "fixed", "value": value}, **extra}


MAP = {
    "id": "ahu",
    "name": "AHU",
    "family": "bacnet",
    "points": [
        fixed("supply", "AI:1", "float32", 12.5, unit="°C", description="Supply air"),
        fixed("setpoint", "AV:1", "float32", 21.5),
        fixed("valve", "AO:1", "float32", 40, unit="%"),
        fixed("alarm", "BI:1", "bool", True),
        fixed("fan", "BO:1", "bool", False),
        fixed("enable", "BV:1", "bool", False),
        fixed("state", "MSI:1", "uint8", 3),
        fixed("speed", "MSO:1", "uint8", 1),
        fixed("mode", "MSV:1", "uint16", 2),
        fixed("sealed", "AV:2", "float32", 1, access="r"),
        *(fixed(f"spare{index}", f"AI:{index}", "float32", index) for index in range(1000, 1400)),
    ],
}
INSTANCE = 77


async def refused(request, reason):
    try:
        result = await request
    except ErrorRejectAbortNack as error:
        result = error
    assert isinstance(result, ErrorRejectAbortNack) and str(result.reason) == reason, (result, reason)
    return result


async def use(port):
    local = DeviceObject(objectIdentifier=("device", 9), objectName="client", vendorIdentifier=999)
    app = NormalApplication(local, IPv4Address(f"127.0.0.1:{free_port(socket.SOCK_DGRAM)}"))
    device = Address(f"127.0.0.1:{port}")
    try:
        found = await app.who_is(INSTANCE, INSTANCE, address=device, timeout=3)
        assert [answer.iAmDeviceIdentifier[1] for answer in found] == [INSTANCE], found
        has = await app.who_has(object_name="supply", address=device, timeout=3)
        assert [answer.objectIdentifier for answer in has] == [ObjectIdentifier("analog-input,1")], has

        async def read(object_id, name="present-value", index=None):
            return await app.read_property(device, object_id, name, index)

        async def write(object_id, value, priority=None):
            result = await app.write_property(device, object_id, "present-value", value, priority=priority)
            if isinstance(result, ErrorRejectAbortNack):
                raise result

        expected = {
            "analog-input,1": 12.5, "analog-value,1": 21.5, "analog-output,1": 40, "binary-input,1": 1,
            "binary-output,1": 0, "binary-value,1": 0, "multi-state-input,1": 3, "multi-state-output,1": 1,
            "multi-state-value,1": 2,
        }  # fmt: skip
        for object_id, value in expected.items():
            assert await read(object_id) == value, object_id
            # Every listed property must decode as the type that the standard gives it.
            for name in await read(object_id, "property-list"):
                await read(object_id, name)
        for name in await read(f"device,{INSTANCE}", "property-list"):
            if str(name) != "object-list":
                await read(f"device,{INSTANCE}", name)
        assert await read("analog-input,1", "units") == EngineeringUnits.degreesCelsius
        assert await read("analog-output,1", "units") == EngineeringUnits.percent
        assert await read("analog-input,1", "description") == "Supply air"
        assert await read(f"device,{INSTANCE}", "object-name") == "R1"

        # 411 object identifiers do not fit in one APDU, so the client has to read them one by one.
        aborted = await refused(read(f"device,{INSTANCE}", "object-list"), "segmentation-not-supported")
        assert isinstance(aborted, AbortPDU), aborted
        assert await read(f"device,{INSTANCE}", "object-list", 0) == 411
        assert await read(f"device,{INSTANCE}", "object-list", 2) == ObjectIdentifier("analog-input,1")

        rows = await app.read_property_multiple(device, ["analog-input,1", ["all"], "binary-value,1", ["present-value", "units"]])
        values = {(str(row[0]), str(row[1])): row[3] for row in rows}
        assert values["analog-input,1", "present-value"] == 12.5 and values["binary-value,1", "present-value"] == 0, values
        assert values["analog-input,1", "object-name"] == "supply", values
        assert str(values["binary-value,1", "units"].errorCode) == "unknown-property", values

        await write("analog-value,1", 30.5)
        await write("analog-value,1", 10.25, priority=8)
        assert await read("analog-value,1") == 10.25
        assert await read("analog-value,1", "priority-array", 0) == 16
        assert len(await read("analog-value,1", "priority-array")) == 16
        await write("analog-value,1", Null(()), priority=8)
        assert await read("analog-value,1") == 30.5
        await write("analog-value,1", Null(()), priority=16)
        assert await read("analog-value,1") == 21.5
        await write("binary-output,1", "active")
        assert await read("binary-output,1") == 1
        await write("multi-state-value,1", 5)
        assert await read("multi-state-value,1") == 5

        await refused(write("analog-input,1", 1.0), "write-access-denied")
        await refused(write("analog-value,2", 1.0), "write-access-denied")
        await refused(write("multi-state-value,1", 0), "value-out-of-range")
        await refused(read("analog-input,9"), "unknown-object")
        await refused(read("analog-input,1", "priority-array"), "unknown-property")
    finally:
        app.close()


port = free_port(socket.SOCK_DGRAM)
options = {"deviceInstance": INSTANCE}
with simulator([MAP], [{"id": "r1", "name": "R1", "map": "ahu", "protocol": "bacnet", "port": port, "options": options}]):
    asyncio.run(asyncio.wait_for(use(port), 40))
print("ok")
