"""Reads and writes an asyncua server with FieldMock's own OPC UA client.

uv run --no-project --python 3.13 --with asyncua==3.0.1 --with pyyaml==6.0.3 python tests/interop/opcua_client.py target/debug/fieldmock
"""

import asyncio
import sys

try:
    from asyncua import Server, ua
except ImportError as error:
    print(f"skipped: asyncua is not available ({error})")
    sys.exit(0)

from poller import Poller
from simulator import free_port

T = ua.VariantType
# name, node id, type of the point, type of the node, first value, text to write, value after it
ROWS = [
    ("temperature", "ns=2;s=Line1.Temperature", "float32", T.Float, 21.5, "-0.25", -0.25),
    ("speed", "ns=2;i=1001", "int16", T.Int16, -125, "77", 77),
    ("total", "ns=2;s=Total", "uint64", T.UInt64, 12345678901, "18446744073709551615", 2**64 - 1),
    ("low", "ns=2;s=Low", "int64", T.Int64, -(2**40), "-5", -5),
    ("small", "ns=2;s=Small", "int8", T.SByte, -3, "100", 100),
    ("byte", "ns=2;s=Byte", "uint8", T.Byte, 200, "9", 9),
    ("wave", "ns=2;s=Wave", "float64", T.Double, 0.1, "2.5", 2.5),
    ("running", "ns=2;s=Running", "bool", T.Boolean, True, "0", False),
    ("label", "ns=2;s=Label", "string", T.String, "pump", "valve", "valve"),
]


async def main():
    port = free_port()
    server = Server()
    await server.init()
    server.set_endpoint(f"opc.tcp://127.0.0.1:{port}/")
    server.set_security_policy([ua.SecurityPolicyType.NoSecurity])
    await server.register_namespace("urn:test")
    nodes = {}
    for name, at, _, kind, value, *_ in ROWS:
        nodes[name] = await server.nodes.objects.add_variable_with_id(ua.NodeId.from_string(at), ua.QualifiedName(name, 2), ua.Variant(value, kind))
        await nodes[name].set_writable()
    points = [{"name": row[0], "at": row[1], "type": row[2], **({"length": 8} if row[2] == "string" else {})} for row in ROWS]
    points += [{"name": "missing", "at": "ns=2;s=Missing", "type": "bool"}, {"name": "other", "at": "ns=2;i=1001", "type": "uint16"}]
    # A map may not use an address twice, so the wrong type gets a node of its own.
    points[-1]["at"] = "ns=2;s=Other"
    await server.nodes.objects.add_variable_with_id(ua.NodeId.from_string("ns=2;s=Other"), ua.QualifiedName("other", 2), ua.Variant(1, T.Int32))
    client = Poller({"family": "opcua", "points": points}, {"protocol": "opcua", "port": port})
    async with server:
        first = {row[0]: str(row[4]).lower() for row in ROWS}
        await asyncio.to_thread(client.expect, {**first, "missing": None, "other": None})
        await asyncio.to_thread(client.write, {row[0]: row[5] for row in ROWS})
        for name, *_, wanted in ROWS:
            assert await nodes[name].read_value() == wanted, (name, await nodes[name].read_value())


asyncio.run(main())
print("ok")
