"""Finds and reads the solar inverter example with pysunspec2, the Python client of the SunSpec Alliance.

uv run -q --no-project --python 3.13 --with pysunspec2==1.3.8 --with pyyaml==6.0.3 python tests/interop/sunspec.py target/debug/fieldmock
"""

import sys
from pathlib import Path

try:
    import yaml
    from sunspec2.modbus.client import SunSpecModbusClientDeviceTCP
except ImportError as error:
    print("skipped: pysunspec2 is not available:", error)
    sys.exit(0)

from simulator import free_port, simulator

SAMPLE = Path(__file__).parents[2] / "crates/engine/sample/maps/solar-inverter.yaml"


def close(actual, expected, share=0.02):
    assert abs(actual - expected) <= abs(expected) * share + 25, (actual, expected)


def main():
    port = free_port()
    device = {"id": "pv", "name": "PV", "map": "solar-inverter", "port": port, "unitId": 3}
    with simulator(maps=[yaml.safe_load(SAMPLE.read_text(encoding="utf-8"))], devices=[device], freeze=True):
        client = SunSpecModbusClientDeviceTCP(slave_id=3, ipaddr="127.0.0.1", ipport=port, timeout=5)
        client.scan()
        assert client.base_addr == 40000, client.base_addr
        assert [key for key in client.models if isinstance(key, int)] == [1, 103], client.models
        common, inverter = client.models[1][0], client.models[103][0]
        assert (common.Mn.value, common.Md.value, common.SN.value) == ("FieldMock", "PV-50K", "FM-PV-0001")
        read = {name: point.cvalue for name, point in inverter.points.items()}
        print({name: value for name, value in read.items() if value is not None})
        assert 0 < read["W"] <= 50000 and 59.9 < read["Hz"] < 60.1 and 218 < read["PhVphA"] < 222
        assert read["PF"] == 99.5 and read["St"] == 4 and read["Evt1"] == 0 and read["WH"] >= 125_000_000
        assert 25 <= read["TmpCab"] <= 45 and read["TmpTrns"] is None
        close(read["A"], read["AphA"] + read["AphB"] + read["AphC"], 0.01)
        close(read["VA"], read["AphA"] * read["PhVphA"] * 3)
        close(read["DCW"], read["DCA"] * read["DCV"])
        close(read["W"] ** 2 + read["VAr"] ** 2, read["VA"] ** 2)
        client.close()


main()
print("ok")
