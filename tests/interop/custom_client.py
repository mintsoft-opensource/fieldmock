"""Reads and writes user-defined frames of plain socket servers with FieldMock's own client. The servers build
and check their frames with struct and binascii.

cargo build -p fieldmock-cli
uv run --no-project --python 3.13 --with pyyaml==6.0.3 python tests/interop/custom_client.py target/debug/fieldmock
"""

import binascii
import socket
import struct
import threading
import time

from poller import Poller
from simulator import free_port

POINTS = [
    {"name": "flow", "at": "0", "type": "float32"},
    {"name": "count", "at": "4", "type": "uint32", "order": "ABCD"},
    {"name": "run", "at": "8.0", "type": "bool"},
    {"name": "alarm", "at": "8.7", "type": "bool", "access": "r"},
]
OPTIONS = {"header": "02 10", "trailer": "03", "checksum": "crc16-ccitt", "match": "05", "requestLength": 3, "writes": True}
SIZE = 14


class Device:
    def __init__(self):
        self.values = [12.5, 70000, 0x81]

    def frame(self):
        flow, count, flags = self.values
        covered = b"\x02\x10" + struct.pack("<f", flow) + struct.pack(">IB", count, flags)
        return covered + struct.pack(">H", binascii.crc_hqx(covered, 0xFFFF)) + b"\x03"

    def take(self, frame):
        if len(frame) == 3:
            assert frame == b"\x05\0\0", frame
            return
        covered, (crc,), end = frame[:11], struct.unpack(">H", frame[11:13]), frame[13:]
        assert covered[:2] == b"\x02\x10" and crc == binascii.crc_hqx(covered, 0xFFFF) and end == b"\x03", frame
        self.values = [*struct.unpack("<f", covered[2:6]), *struct.unpack(">IB", covered[6:11])]


def tcp(device, push):
    server = socket.create_server(("127.0.0.1", 0))

    def serve(stream):
        def pushing():
            try:
                while True:
                    # a frame may arrive in pieces
                    data = device.frame()
                    stream.sendall(data[:5])
                    time.sleep(0.01)
                    stream.sendall(data[5:])
                    time.sleep(0.04)
            except OSError:
                pass

        if push:
            threading.Thread(target=pushing, daemon=True).start()
        with stream:
            while head := stream.recv(1):
                size = 3 if head == b"\x05" else SIZE
                while len(head) < size:
                    head += stream.recv(size - len(head))
                device.take(head)
                if not push:
                    stream.sendall(device.frame())

    def accept():
        while True:
            threading.Thread(target=serve, args=(server.accept()[0],), daemon=True).start()

    threading.Thread(target=accept, daemon=True).start()
    return server.getsockname()[1]


def udp(device, target):
    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.bind(("127.0.0.1", 0))

    def pushing():
        while True:
            try:
                sock.sendto(device.frame(), ("127.0.0.1", target))
            except OSError:
                pass
            time.sleep(0.05)

    def serve():
        while True:
            try:
                data, peer = sock.recvfrom(100)
            except OSError:
                continue
            device.take(data)
            if not target:
                sock.sendto(device.frame(), peer)

    if target:
        threading.Thread(target=pushing, daemon=True).start()
    threading.Thread(target=serve, daemon=True).start()
    return sock.getsockname()[1]


for protocol in ("custom-tcp", "custom-udp"):
    for push in (False, True):
        device, options = Device(), dict(OPTIONS)
        target = free_port(socket.SOCK_DGRAM) if push and protocol == "custom-udp" else 0
        if push:
            options |= {"mode": "push", "intervalMs": 50}
        if target:
            options["pushTo"] = f"127.0.0.1:{target}"
        port = tcp(device, push) if protocol == "custom-tcp" else udp(device, target)
        plant = {"family": "custom", "order": "DCBA", "points": POINTS}
        client = Poller(plant, {"protocol": protocol, "port": port, "options": options})
        client.expect({"flow": "12.5", "count": "70000", "run": "true", "alarm": "true"})
        client.write({"flow": "-3.25", "count": "9", "run": "0"})
        assert device.values == [-3.25, 9, 0x80], (protocol, push, device.values)
        client.expect({"flow": "-3.25", "count": "9", "run": "false", "alarm": "true"})
print("ok")
