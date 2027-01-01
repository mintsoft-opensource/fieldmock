"""Reads and writes the example servers of libiec61850 with FieldMock's own MMS client.

There is no package of that server for every system, so build it first and name the folder that holds
the programs `basic_io` (server_example_basic_io) and `write_handler` (server_example_write_handler):

LIBIEC61850_SERVERS=<folder> uv run --no-project --python 3.13 --with pyyaml==6.0.3 python tests/interop/iec61850_client.py target/debug/fieldmock
"""

import os
import subprocess
import sys
import time
from pathlib import Path

from poller import Poller
from simulator import free_port

folder = os.environ.get("LIBIEC61850_SERVERS")
if not folder:
    print("skipped: LIBIEC61850_SERVERS does not name the example servers of libiec61850")
    sys.exit(0)


def ask(program, ied, points):
    port = free_port()
    server = subprocess.Popen([Path(folder, program), str(port)], stdout=subprocess.PIPE, text=True)
    time.sleep(1)
    device = {"protocol": "iec61850", "port": port, "options": {"ied": ied}}
    return server, Poller({"family": "iec61850", "points": points}, device)


server, client = ask(
    "basic_io",
    "simpleIO",
    [
        {"name": "vendor", "at": "GenericIO/LLN0.NamPlt.vendor[DC]", "type": "string", "length": 40},
        {"name": "health", "at": "GenericIO/LLN0.Health.stVal[ST]", "type": "uint8"},
        {"name": "model", "at": "GenericIO/GGIO1.SPCSO1.ctlModel[CF]", "type": "uint8"},
        {"name": "output", "at": "GenericIO/GGIO1.SPCSO1.stVal[ST]", "type": "bool"},
        {"name": "quality", "at": "GenericIO/GGIO1.AnIn1.q[MX]", "type": "uint16"},
        {"name": "input", "at": "GenericIO/GGIO1.AnIn1.mag.f[MX]", "type": "float32"},
        {"name": "time", "at": "GenericIO/GGIO1.AnIn1.t[MX]", "type": "uint32"},
        {"name": "missing", "at": "GenericIO/GGIO1.Nope.stVal[ST]", "type": "bool"},
        {"name": "nowhere", "at": "Other/GGIO1.AnIn1.mag.f[MX]", "type": "float32"},
        {"name": "other", "at": "GenericIO/GGIO1.AnIn2.mag.f[MX]", "type": "bool"},
    ],
)
try:
    client.expect(
        {"vendor": "MZ", "health": "1", "model": "1", "output": "false", "quality": "0", "missing": None, "nowhere": None, "other": None}
    )
finally:
    server.kill()

server, client = ask(
    "write_handler",
    "ied1",
    [{"name": "limit", "at": "Inverter/ZINV1.OutVarSet.setMag.f[SP]", "type": "float32"}],
)
try:
    client.write({"limit": "42.5"})
    client.expect({"limit": "42.5"})
finally:
    server.kill()
print("ok")
