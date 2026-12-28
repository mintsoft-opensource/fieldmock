"""Reads FieldMock's MTConnect agent with requests and checks every answer against the official 1.3 schemas,
which are downloaded from schemas.mtconnect.org. There is no independent MTConnect client on PyPI.

cargo build -p fieldmock-cli
uv run --no-project --python 3.13 --with requests==2.34.2 --with xmlschema==4.3.2 python tests/interop/mtconnect.py target/debug/fieldmock
"""

import sys
import time
from xml.etree import ElementTree

try:
    import requests
    import xmlschema
except ImportError as error:
    print(f"mtconnect: skipped, requests or xmlschema cannot be loaded: {error}")
    sys.exit(0)

from simulator import free_port, simulator

# 이름을 규칙으로 바꾸는 타입들이 스키마의 요소와 맞는지 본다. MASS 는 1.3 의 Streams 스키마에 요소가 없어 뺐다
SAMPLES = """ACCELERATION ACCUMULATED_TIME AMPERAGE ANGLE ANGULAR_ACCELERATION ANGULAR_VELOCITY AXIS_FEEDRATE CONCENTRATION CONDUCTIVITY
DISPLACEMENT ELECTRICAL_ENERGY FILL_LEVEL FLOW FREQUENCY LENGTH LINEAR_FORCE LOAD PATH_FEEDRATE PH POSITION POWER_FACTOR PRESSURE
RESISTANCE ROTARY_VELOCITY SOUND_PRESSURE STRAIN TEMPERATURE TILT TORQUE VELOCITY VISCOSITY VOLTAGE VOLT_AMPERE VOLT_AMPERE_REACTIVE
WATTAGE""".split()
EVENTS = {"EXECUTION": "ACTIVE", "CONTROLLER_MODE": "AUTOMATIC", "PROGRAM": "O<1>&", "BLOCK": "G01 X1", "TOOL_ID": "T5", "MESSAGE": "펌프"}
fixed = lambda value: {"kind": "fixed", "value": value}
MAP = {
    "id": "mill",
    "name": "Mill",
    "family": "mtconnect",
    "points": [
        *({"name": f"s {kind}", "at": f"sample/{kind}/s{kind}", "type": "float64", "source": fixed(1.5)} for kind in SAMPLES),
        *(
            {"name": kind.lower(), "at": f"event/{kind}/{kind}", "type": "string", "length": 20, "source": fixed(value)}
            for kind, value in EVENTS.items()
        ),
        {"name": "x", "at": "sample/POSITION/x1", "type": "float32", "unit": "mm", "source": {"kind": "saw", "min": -1e-7, "max": 1e20, "periodSec": 5}},
        {"name": "sys", "at": "condition/SYSTEM/sys", "type": "uint16", "source": {"kind": "saw", "min": 0, "max": 2, "periodSec": 2}},
        {"name": "comms", "at": "condition/COMMUNICATIONS/comms", "type": "string", "length": 10, "source": fixed("?")},
    ],
}

schemas = {}
try:
    for kind in ("Devices", "Streams", "Error"):
        found = requests.get(f"https://schemas.mtconnect.org/schemas/MTConnect{kind}_1.3.xsd", timeout=10)
        found.raise_for_status()
        schemas[kind] = xmlschema.XMLSchema11(found.text)
except requests.RequestException as error:
    print(f"mtconnect: the schemas cannot be downloaded, so the XML is only parsed: {error}")


def local(element):
    return element.tag.rsplit("}", 1)[-1]


def get(path, kind, status=200):
    answer = requests.get(f"http://127.0.0.1:{port}{path}", timeout=5)
    assert answer.status_code == status, (path, answer.status_code, answer.text)
    document = ElementTree.fromstring(answer.content)
    assert local(document) == f"MTConnect{kind}", document.tag
    if kind in schemas:
        schemas[kind].validate(document)
    return document


def find(document, name):
    return document.findall(f".//{{*}}{name}")


port = free_port()
device = {"id": "d1", "name": "D1", "map": "mill", "protocol": "mtconnect", "port": port, "options": {"deviceName": "mill"}}
with simulator([MAP], [device]):
    items = {item.get("id"): item.attrib for item in find(get("/probe", "Devices"), "DataItem")}
    assert len(items) == len(MAP["points"]) + 1 and items["x1"]["units"] == "MILLIMETER"
    current = get("/mill/current", "Streams")
    assert {one.get("dataItemId") for one in current.iter() if one.get("dataItemId")} == set(items)
    assert find(current, "Program")[0].text == "O<1>&" and find(current, "Message")[0].text == "펌프"
    assert find(current, "Unavailable")[0].get("dataItemId") == "comms"

    # 처음부터 순번을 따라가면 빠짐없이 이어진다
    following, seen, levels = 1, [], set()
    for _ in range(60):
        document = get(f"/sample?from={following}&count=20", "Streams")
        part = [one for one in document.iter() if one.get("dataItemId")]
        levels |= {local(one) for one in part if one.get("dataItemId") == "sys"}
        seen += sorted(int(one.get("sequence")) for one in part)
        following = int(find(document, "Header")[0].get("nextSequence"))
        if not part:
            requests.get(f"http://127.0.0.1:{port}/current", timeout=5)
            time.sleep(0.1)
    assert seen == list(range(1, following)) and following > len(items) + 5, seen
    assert levels == {"Normal", "Warning", "Fault"}, levels
    assert find(get("/sample?from=999999", "Error", 404), "Error")[0].get("errorCode") == "OUT_OF_RANGE"
    get("/current?interval=100", "Error", 400)
print("mtconnect: requests read the agent;", "the XML matches the official 1.3 schemas" if len(schemas) == 3 else "the schemas were skipped")
