"""Reads and writes a cpppo server with FieldMock's own EtherNet/IP client.

uv run --no-project --python 3.13 --with cpppo==6.1.0 --with pyyaml==6.0.3 python tests/interop/enip_client.py target/debug/fieldmock
"""

import subprocess
import sys
import time

from poller import Poller
from simulator import free_port

port = free_port()
tags = ["Speed=REAL", "Count=INT", "Total=DINT", "Small=SINT", "Run=BOOL", "Other=INT", "Recipe=DINT[400]"]
server = subprocess.Popen([sys.executable, "-m", "cpppo.server.enip", "--address", f"127.0.0.1:{port}", *tags], stderr=subprocess.PIPE, text=True)
time.sleep(3)
if server.poll() is not None:
    print("skipped: cpppo cannot be started:", server.stderr.read()[-300:])
    sys.exit(0)

points = [
    {"name": "speed", "at": "Speed", "type": "float32"},
    {"name": "count", "at": "Count", "type": "int16"},
    {"name": "total", "at": "Total", "type": "uint32"},
    {"name": "small", "at": "Small", "type": "int8"},
    {"name": "run", "at": "Run", "type": "bool"},
    {"name": "third", "at": "Recipe[3]", "type": "int32"},
    {"name": "far", "at": "Recipe[300]", "type": "int32"},
    {"name": "gone", "at": "Missing", "type": "int32"},
    {"name": "wrong", "at": "Other", "type": "float32"},
]
try:
    client = Poller({"family": "cip", "points": points}, {"protocol": "enip", "port": port})
    client.expect({"speed": "0", "count": "0", "run": "false", "third": "0", "gone": None, "wrong": None})
    values = {"speed": "-3.25", "count": "-1234", "total": "100000", "small": "-9", "run": "true", "third": "33", "far": "-300"}
    client.write(values)
    client.expect(values)
finally:
    server.terminate()
print("ok")
