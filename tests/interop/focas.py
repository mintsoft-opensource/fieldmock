"""Reads FieldMock with pyfanuc, an open-source FOCAS client that was written from recorded packets.

cargo build -p fieldmock-cli
python tests/interop/focas.py target/debug/fieldmock

The package named pyfanuc on PyPI is another project that wraps the FANUC library, so the one file this script needs
comes from GitHub at a fixed commit and is checked against its hash.
"""

import hashlib
import sys
import types
import urllib.request

from simulator import free_port, simulator

COMMIT = "da8d9a73148f637276ed1e86b5f04f9965a01b75"
SHA256 = "c72054a150b4f3457898635a473bff48e4cff30a61f30b39e2b95252d14f443d"


def load_client():
    url = f"https://raw.githubusercontent.com/diohpix/pyfanuc/{COMMIT}/pyfanuc.py"
    try:
        source = urllib.request.urlopen(url, timeout=15).read()
    except OSError as error:
        print(f"skipped: pyfanuc could not be downloaded ({error})")
        sys.exit(0)
    assert hashlib.sha256(source).hexdigest() == SHA256, "pyfanuc.py is not the expected file"
    module = types.ModuleType("pyfanuc")
    exec(compile(source, "pyfanuc.py", "exec"), module.__dict__)
    return module.pyfanuc


def point(at, kind, value):
    return {"name": at, "at": at, "type": kind, "source": {"kind": "fixed", "value": value}}


POINTS = [
    point("macro:500", "float64", 12.5),
    point("macro:501", "float64", -0.0625),
    point("macro:503", "int32", 7),
    point("param:6711", "int32", 123456),
    point("param:1320.1", "int32", 1000),
    point("param:1320.2", "int32", -2000),
    point("param:20", "uint8", 4),
    point("diag:980.1", "int32", -598358),
    point("pmcR:100", "uint16", 600),
    point("pmcD:2204", "int32", 70000),
    point("pmcG:43.5", "bool", True),
    point("pmcG:43.0", "bool", True),
    point("axis:1", "float64", 123.456),
    point("axis:2", "float64", -0.001),
    point("axis:1.machine", "float64", 10),
    point("axis:1.dist", "float64", 1.5),
    point("status:run", "uint16", 3),
    point("status:alarm", "uint16", 1),
    point("program:run", "int32", 1234),
    point("program:main", "int32", 1000),
    point("feed", "float64", 1500),
    point("spindle", "float64", 8000),
    point("alarm", "int32", 5),
]

Client = load_client()


def check(port, cnc, slots):
    client = Client("127.0.0.1", port)
    assert client.connect()
    assert (client.sysinfo["cnctype"], client.sysinfo["maxaxis"], client.sysinfo["axes"]) == (cnc, slots, b"03"), client.sysinfo
    status = client.statinfo()
    assert (status["run"], status["alarm"], status["aut"]) == (3, 1, 0), status
    assert client.readmacro(500, 503) == {500: 12.5, 501: -0.0625, 502: None, 503: 7}
    assert client.readmacro(900) is None
    assert client.readparam(0, 6711)[6711] == {"type": 3, "axis": 0, "data": [123456]}
    assert client.readparam(-1, 1320)[1320]["data"] == [1000, -2000] + [0] * (slots - 2)
    assert client.readparam(2, 1320)[1320] == {"type": 3, "axis": 2, "data": [-2000]}
    assert client.readparam(0, 20)[20]["data"] == [4]
    assert client.readdiag(1, 980)[980] == {"type": 2, "axis": 1, "data": [-598358]}
    assert client.readpmc(1, 5, 100) == {100: 600}
    assert client.readpmc(0, 5, 100, 2) == {100: 0x58, 101: 0x02}
    assert client.readpmc(2, 9, 2204) == {2204: 70000}
    assert client.readpmc(0, 0, 43) == {43: 0b100001}
    axes = client.readaxes(client.ABS | client.REF | client.DIST | client.REL | client.SKIP)
    assert axes["ABS"] == [123.456, -0.001] + [0] * (slots - 2), axes
    assert (axes["REF"][0], axes["DIST"][0], axes["REL"][0]) == (10, 1.5, 0), axes
    assert client.readprognum() == {"run": 1234, "main": 1000}
    assert (client.readactfeed(), client.readactspindlespeed(), client.readalarm()) == (1500, 8000, 5)
    assert client.disconnect()


new, old = free_port(), free_port()
devices = [
    {"id": "new", "name": "31i", "map": "cnc", "protocol": "focas", "port": new},
    {"id": "old", "name": "16i", "map": "cnc", "protocol": "focas", "port": old, "options": {"cnc": "16"}},
]
with simulator([{"id": "cnc", "name": "CNC", "family": "focas", "points": POINTS}], devices):
    check(new, b"31", 32)
    check(old, b"16", 8)
print(f"focas: read with pyfanuc {COMMIT[:7]}")
