"""Reads and writes custom TCP and UDP frames with plain sockets. The frames are built here with struct and binascii.

cargo build -p fieldmock-cli
python tests/interop/custom.py target/debug/fieldmock
"""

import binascii
import socket
import struct

from simulator import free_port, simulator

MAP = {
    "id": "frame",
    "name": "Frame",
    "family": "custom",
    "order": "DCBA",
    "points": [
        {"name": "flow", "at": "0", "type": "float32", "source": {"kind": "fixed", "value": 12.5}},
        {"name": "count", "at": "4", "type": "uint32", "order": "ABCD", "source": {"kind": "fixed", "value": 70000}},
        {"name": "run", "at": "8.0", "type": "bool", "source": {"kind": "fixed", "value": True}},
        {"name": "alarm", "at": "8.7", "type": "bool", "access": "r", "source": {"kind": "fixed", "value": True}},
    ],
}
OPTIONS = {"header": "02 10", "trailer": "03", "checksum": "crc16-ccitt", "match": "05", "requestLength": 1, "writes": True}


def frame(flow, count, flags):
    covered = b"\x02\x10" + struct.pack("<f", flow) + struct.pack(">IB", count, flags)
    return covered + struct.pack(">H", binascii.crc_hqx(covered, 0xFFFF)) + b"\x03"


def check(ask):
    assert ask(b"\x05") == frame(12.5, 70000, 0x81)
    # the read-only alarm bit stays on
    assert ask(frame(-3.25, 9, 0x00)) == frame(-3.25, 9, 0x80)
    assert ask(b"\x05") == frame(-3.25, 9, 0x80)


tcp, udp = free_port(), free_port(socket.SOCK_DGRAM)
devices = [
    {"id": "t", "name": "T", "map": "frame", "protocol": "custom-tcp", "port": tcp, "options": OPTIONS},
    {"id": "u", "name": "U", "map": "frame", "protocol": "custom-udp", "port": udp, "options": OPTIONS},
]
with simulator([MAP], devices):
    with socket.create_connection(("127.0.0.1", tcp), 5) as stream, stream.makefile("rb") as reader:

        def over_tcp(request):
            stream.sendall(request)
            return reader.read(14)

        check(over_tcp)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as client:
        client.settimeout(5)
        client.connect(("127.0.0.1", udp))

        def over_udp(request):
            client.send(request)
            return client.recv(100)

        check(over_udp)
print("custom frames: read and written over TCP and UDP")
