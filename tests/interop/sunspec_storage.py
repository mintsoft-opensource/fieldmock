"""Finds, reads and commands the PCS, battery and ESS examples with pysunspec2, the client of the SunSpec Alliance.

uv run -q --no-project --python 3.13 --with pysunspec2==1.3.8 --with pyyaml==6.0.3 python tests/interop/sunspec_storage.py target/debug/fieldmock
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

MAPS = Path(__file__).parents[2] / "crates/engine/sample/maps"
MODELS = {"pcs": [1, 701, 704, 714], "bss": [1, 802, 803], "ess": [1, 701, 704, 713, 715]}


def close(actual, expected, share=0.02):
    assert abs(actual - expected) <= abs(expected) * share + 50, (actual, expected)


def write(owner, name, value):
    point = getattr(owner, name)
    point.cvalue = value
    owner.write()
    owner.read()
    assert point.cvalue == value, (point.pdef["name"], point.cvalue, value)


def measured(ac):
    assert (ac.ACType.value, ac.InvSt.value, ac.ConnSt.value, ac.Alrm.value) == (2, 3, 1, 0)
    assert -100_000 <= ac.W.cvalue <= 100_000 and 59.9 < ac.Hz.cvalue < 60.1 and 218 < ac.LNV.cvalue < 222
    close(ac.W.cvalue, ac.WL1.cvalue + ac.WL2.cvalue + ac.WL3.cvalue)
    close(ac.VA.cvalue, (ac.AL1.cvalue + ac.AL2.cvalue + ac.AL3.cvalue) * 220)
    close(ac.W.cvalue**2 + ac.Var.cvalue**2, ac.VA.cvalue**2)
    assert ac.TotWhInj.cvalue >= 182_500_000 and ac.TmpTrns.value is None


def commanded(control):
    assert control.WSetMod.value == 1 and control.PFWInj.PF.cvalue == 1.0
    write(control, "WSet", -50_000)
    write(control, "WSetEna", 1)
    write(control, "WMaxLimPct", 80.5)
    write(control.PFWAbsRvrt, "PF", 0.95)


def main():
    port = free_port()
    maps = [yaml.safe_load((MAPS / f"{name}.yaml").read_text(encoding="utf-8")) for name in MODELS]
    devices = [{"id": name, "name": name, "map": name, "port": port, "unitId": unit} for unit, name in enumerate(MODELS, 4)]
    with simulator(maps=maps, devices=devices, freeze=True):
        found = {}
        for unit, name in enumerate(MODELS, 4):
            client = SunSpecModbusClientDeviceTCP(slave_id=unit, ipaddr="127.0.0.1", ipport=port, timeout=5)
            client.scan()
            assert [key for key in client.models if isinstance(key, int)] == MODELS[name], (name, client.models)
            found[name] = {key: client.models[key][0] for key in MODELS[name]}
            assert found[name][1].Mn.value == "FieldMock"
        pcs, bss, ess = found["pcs"], found["bss"], found["ess"]
        measured(pcs[701])
        measured(ess[701])
        commanded(pcs[704])
        commanded(ess[704])

        dc = pcs[714]
        battery = dc.Prt[0]
        assert (dc.NPrt.value, battery.PrtTyp.value, battery.IDStr.value, battery.DCSta.value) == (1, 1, "BATTERY", 1)
        close(battery.DCW.cvalue, battery.DCA.cvalue * battery.DCV.cvalue)
        assert dc.DCW.cvalue == battery.DCW.cvalue and pcs[701].W.cvalue * dc.DCW.cvalue >= 0

        base, bank = bss[802], bss[803]
        assert (base.WHRtg.cvalue, base.Typ.value, base.State.value, base.ChaSt.value) == (215_000, 4, 3, None)
        assert 58 <= base.SoC.cvalue <= 62 and 3.1 < base.CellVMin.cvalue < base.CellVMax.cvalue < 3.3
        close(base.W.cvalue, base.A.cvalue * base.V.cvalue)
        assert bank.NStr.value == 2 and len(bank.string) == 2
        close(base.A.cvalue * 100, sum(string.StrA.cvalue for string in bank.string) * 100)
        assert all(string.StrNMod.value == 15 and 24 <= string.StrModTmpMin.cvalue <= 26 for string in bank.string)
        write(base, "SoCRsvMin", 20.0)
        write(base, "SetOp", 2)
        write(bank.string[1], "StrSetCon", 2)

        storage, operation = ess[713], ess[715]
        close(storage.WHAvail.cvalue, storage.WHRtg.cvalue * storage.SoC.cvalue / 100, 0.08)
        write(operation, "OpCtl", 0)
        write(operation, "ControllerHb", 70_000)


main()
print("ok")
