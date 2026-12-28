"""Browses, reads, writes and subscribes to an OPC UA device with asyncua.

cargo build -p fieldmock-cli
uv run -q --no-project --python 3.13 --with asyncua==3.0.1 python tests/interop/opcua.py target/debug/fieldmock
"""

import asyncio
import sys

try:
    from asyncua import Client, ua
except ImportError as error:
    print(f"skipped: asyncua is not available ({error})")
    sys.exit(0)

from simulator import free_port, simulator


def fixed(value):
    return {"kind": "fixed", "value": value}


POINTS = [
    {"name": "Temperature", "at": "ns=2;s=Line1.Temperature", "type": "float32", "source": fixed(21.5)},
    {"name": "Speed", "at": "ns=2;i=1001", "type": "int16", "scale": 0.1, "source": fixed(-12.5)},
    {"name": "Serial", "at": "ns=4;s=|var|PLC.Serial", "type": "uint32", "access": "r", "source": fixed(4000000000)},
    {"name": "Running", "at": "ns=2;s=Running", "type": "bool", "source": fixed(True)},
    {"name": "Label", "at": "ns=2;s=Label", "type": "string", "length": 8, "source": fixed("pump")},
    {"name": "Total", "at": "ns=2;s=Total", "type": "uint64", "source": fixed(12345678901)},
    {"name": "Wave", "at": "ns=2;s=Wave", "type": "float64", "source": {"kind": "counter", "min": 0, "max": 1000, "step": 1}},
]


async def refused(action, code):
    try:
        await action
    except ua.UaStatusCodeError as error:
        assert error.code == code, error
    else:
        raise AssertionError(f"expected {ua.StatusCode(code)}")


class Changes:
    def __init__(self):
        self.seen = {}

    def datachange_notification(self, node, value, _data):
        self.seen.setdefault(node.nodeid.to_string(), []).append(value)


async def until(check):
    for _ in range(100):
        if check():
            return
        await asyncio.sleep(0.1)
    raise AssertionError("timed out")


async def use(port):
    url = f"opc.tcp://127.0.0.1:{port}/"
    endpoints = await Client(url).connect_and_get_server_endpoints()
    assert [(e.EndpointUrl, e.SecurityPolicyUri.rsplit("#")[-1]) for e in endpoints] == [(url, "None")], endpoints

    async with Client(url) as client:
        folders = {(await node.read_browse_name()).Name: node for node in await client.nodes.objects.get_children()}
        points = {(await node.read_browse_name()).Name: node for node in await folders["Plant"].get_children()}
        assert {name: node.nodeid.to_string() for name, node in points.items()} == {p["name"]: p["at"] for p in POINTS}
        namespaces = await client.get_namespace_array()
        assert len(namespaces) == 5, namespaces

        expected = {
            "Temperature": (21.5, ua.VariantType.Float),
            "Speed": (-125, ua.VariantType.Int16),
            "Serial": (4000000000, ua.VariantType.UInt32),
            "Running": (True, ua.VariantType.Boolean),
            "Label": ("pump", ua.VariantType.String),
            "Total": (12345678901, ua.VariantType.UInt64),
        }
        for name, (value, kind) in expected.items():
            got = (await points[name].read_data_value()).Value
            assert (got.Value, got.VariantType) == (value, kind), (name, got)
            assert await points[name].read_data_type_as_variant_type() == kind

        changes = Changes()
        subscription = await client.create_subscription(100, changes)
        for name in ("Speed", "Wave"):
            await subscription.subscribe_data_change(points[name])
        await until(lambda: len(changes.seen.get("ns=2;s=Wave", [])) >= 3)

        await points["Speed"].write_value(300, ua.VariantType.Int16)
        assert await points["Speed"].read_value() == 300
        await until(lambda: changes.seen["ns=2;i=1001"] == [-125, 300])
        await subscription.delete()

        await points["Label"].write_value("tank")
        assert await points["Label"].read_value() == "tank"
        await points["Total"].write_value(2**60 + 1, ua.VariantType.UInt64)
        assert await points["Total"].read_value() == 2**60 + 1

        codes = ua.StatusCodes
        await refused(points["Serial"].write_value(1, ua.VariantType.UInt32), codes.BadNotWritable)
        assert await points["Serial"].read_value() == 4000000000
        await refused(points["Speed"].write_value(1.5, ua.VariantType.Double), codes.BadTypeMismatch)
        await refused(points["Label"].write_value("longer than eight"), codes.BadOutOfRange)
        await refused(client.get_node(ua.NodeId.from_string("ns=2;s=Missing")).read_value(), codes.BadNodeIdUnknown)


def main():
    port = free_port()
    device = {"id": "d1", "name": "Plant", "map": "m", "protocol": "opcua", "host": "127.0.0.1", "port": port}
    with simulator([{"id": "m", "name": "M", "family": "opcua", "points": POINTS}], [device]):
        asyncio.run(asyncio.wait_for(use(port), 40))
    print("opcua: asyncua browsed, read, wrote and subscribed")


main()
