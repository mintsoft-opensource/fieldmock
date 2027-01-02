"""Reads and writes FieldMock FINS devices over UDP and TCP with the fins package, an independent client.

    uv run --no-project --python 3.13 --with fins==1.0.5 python tests/interop/fins.py target/debug/fieldmock
"""

import socket
import sys
from pathlib import Path

# This script has the name of the package it tests, so its folder must not come first.
here = str(Path(__file__).resolve().parent)
sys.path = [entry for entry in sys.path if entry and str(Path(entry).resolve()) != here] + [here]

try:
    from fins import FinsPLCMemoryAreas
    from fins.tcp import TCPFinsConnection
    from fins.udp import UDPFinsConnection
except ImportError as error:
    print(f"skipped: {error}")
    sys.exit(0)

from simulator import free_port, simulator


def fixed(name, at, kind, value, **more):
    return {"name": name, "at": at, "type": kind, "source": {"kind": "fixed", "value": value}, **more}


PLC = {
    "id": "plc", "name": "PLC", "family": "fins", "order": "CDAB",
    "points": [
        fixed("speed", "D100", "int16", -1200),
        fixed("total", "D102", "uint32", 305419896),
        fixed("flow", "D104", "float32", 12.5),
        fixed("energy", "H10", "float64", -0.125),
        fixed("work", "W5", "uint16", 77),
        fixed("serial", "D200", "uint16", 9, access="r"),
        fixed("bank", "E1_7", "uint16", 0x0102),
        *[fixed(f"b{n}", f"CIO10.{n:02}", "bool", n % 3 == 0) for n in range(16)],
    ],
}
AREAS = FinsPLCMemoryAreas()


def check(plc):
    assert plc.read("d", 100, "i") == -1200
    assert plc.read("d", 102, "udi") == 305419896
    assert plc.read("d", 104, "r") == 12.5
    assert plc.read("h", 10, "l") == -0.125
    assert plc.read("w", 5, "ui") == 77
    # 10 bytes of header, 2 of command and 2 of end code come before the data
    bits = plc.memory_area_read(AREAS.CIO_BIT, bytes([0, 10, 0]), 16)
    assert bits[12:] == bytes(2) + bytes(int(n % 3 == 0) for n in range(16)), bits
    assert plc.memory_area_read(AREAS.EM1_WORD, bytes([0, 7, 0]), 1)[12:] == bytes([0, 0, 1, 2])

    assert plc.write(321, "d", 100, "i").end_code == b"\0\0"
    assert plc.write(-2.5, "d", 104, "r").end_code == b"\0\0"
    assert plc.write(4000000000, "d", 102, "udi").end_code == b"\0\0"
    assert plc.read("d", 100, "i") == 321
    assert (plc.read("d", 102, "udi"), plc.read("d", 104, "r")) == (4000000000, -2.5)
    assert plc.memory_area_write(AREAS.CIO_BIT, bytes([0, 10, 1]), b"\1\0", 2)[12:] == b"\0\0"
    assert plc.memory_area_read(AREAS.CIO_BIT, bytes([0, 10, 0]), 4)[12:] == b"\0\0\1\1\0\1"

    assert plc.write(1, "d", 200, "ui").end_code == b"\x21\x01"
    assert plc.read("d", 200, "ui") == 9
    assert plc.memory_area_read(AREAS.DATA_MEMORY_WORD, bytes([1, 44, 0]), 1)[12:] == b"\x11\x03"
    assert plc.cpu_unit_data_read()[14:].startswith(b"CJ2H-CPU68 ")
    assert plc.cpu_unit_status_read()[12:16] == b"\0\0\1\4"


udp_port, tcp_port = free_port(socket.SOCK_DGRAM), free_port()
devices = [
    {"id": "udp", "name": "UDP", "map": "plc", "protocol": "fins", "port": udp_port, "options": {"transport": "udp"}},
    {"id": "tcp", "name": "TCP", "map": "plc", "protocol": "fins", "port": tcp_port, "options": {"transport": "tcp", "node": 9}},
]
with simulator([PLC], devices):
    udp = UDPFinsConnection()
    udp.dest_node_add, udp.srce_node_add = 1, 25
    udp.connect("127.0.0.1", udp_port, bind_port=0)
    check(udp)
    print("fins udp: ok")
    tcp = TCPFinsConnection()
    tcp.connect("127.0.0.1", tcp_port, connection_timeout=5)
    assert (tcp.dest_node_add, tcp.srce_node_add) == (9, 239)
    check(tcp)
    print("fins tcp: ok")
