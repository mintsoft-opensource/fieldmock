"""Reads and writes FieldMock over HTTP with requests.

cargo build -p fieldmock-cli
uv run --no-project --python 3.13 --with requests==2.34.2 python tests/interop/http.py target/debug/fieldmock
"""

import sys
from pathlib import Path

# 이 파일의 이름이 표준 라이브러리의 http 를 가리지 않게 폴더를 경로의 끝으로 옮긴다
folder = str(Path(__file__).parent)
sys.path = [entry for entry in sys.path if entry != folder] + [folder]

try:
    import requests
except ImportError as error:
    print(f"http: skipped, requests cannot be loaded: {error}")
    sys.exit(0)

from simulator import free_port, simulator

MAP = {
    "id": "line",
    "name": "Line",
    "family": "http",
    "points": [
        {"name": "temperature", "at": "/api/line1/temperature", "type": "float32", "unit": "C", "source": {"kind": "fixed", "value": 21.5}},
        {"name": "running", "at": "/api/line1/running", "type": "bool"},
        {"name": "serial", "at": "/api/serial", "type": "uint64", "access": "r", "source": {"kind": "fixed", "value": 2**63}},
        {"name": "label", "at": "/api/라벨", "type": "string", "length": 20, "source": {"kind": "fixed", "value": "펌프"}},
    ],
}

port = free_port()
device = {"id": "d1", "name": "D1", "map": "line", "protocol": "http", "port": port}
with simulator([MAP], [device]), requests.Session() as session:
    base = f"http://127.0.0.1:{port}/api"
    get = lambda path: session.get(f"{base}/{path}", timeout=5).json()
    assert get("line1/temperature") == {"path": "/api/line1/temperature", "name": "temperature", "value": 21.5, "unit": "C"}
    assert get("serial")["value"] == 2**63
    assert get("라벨")["value"] == "펌프"
    assert session.put(f"{base}/line1/temperature", json=-3.25, timeout=5).json()["value"] == -3.25
    assert session.post(f"{base}/line1/running", json={"value": True}, timeout=5).status_code == 200
    # 길이를 모르는 본문은 chunked 로 간다
    assert session.put(f"{base}/라벨", data=iter([b'"val', b've"']), timeout=5).status_code == 200
    assert [point["value"] for point in get("line1")] == [-3.25, True]
    assert get("라벨")["value"] == "valve"
    assert session.put(f"{base}/serial", json=1, timeout=5).status_code == 405
    assert session.get(f"{base}/missing", timeout=5).status_code == 404
    assert session.put(f"{base}/line1/running", json=False, headers={"Origin": "http://example.com"}, timeout=5).status_code == 403
    assert session.head(f"{base}/serial", timeout=5).status_code == 200
print("http: requests read and wrote")
