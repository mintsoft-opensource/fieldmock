"""Starts FieldMock devices for the scripts in this folder.

    with simulator(maps=[{...}], devices=[{...}]) as sim:
        ...
"""

import json
import os
import socket
import subprocess
import sys
import tempfile
from contextlib import contextmanager
from pathlib import Path


def free_port(kind=socket.SOCK_STREAM):
    with socket.socket(socket.AF_INET, kind) as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


@contextmanager
def simulator(maps, devices, freeze=False):
    """Maps and devices are the JSON form of the workspace files. Every device is started."""
    binary = str(Path(sys.argv[1]).with_suffix(".exe" if os.name == "nt" else "").resolve())
    with tempfile.TemporaryDirectory(ignore_cleanup_errors=True) as folder:
        plant = Path(folder, "plant")
        (plant / "maps").mkdir(parents=True)
        for item in maps:
            (plant / "maps" / f"{item['id']}.yaml").write_text(json.dumps(item), encoding="utf-8")
        (plant / "workspace.yaml").write_text(json.dumps({"schema": 1, "devices": devices}), encoding="utf-8")
        command = [binary, "run", str(plant), *(["--freeze"] if freeze else [])]
        env = {**os.environ, "FIELDMOCK_HOME": str(Path(folder, "home"))}
        engine = subprocess.Popen(command, env=env, stdout=subprocess.PIPE, text=True, encoding="utf-8")
        try:
            while "Running" not in (line := engine.stdout.readline()):
                assert line, "the simulator stopped"
            yield engine
        finally:
            engine.terminate()
            engine.wait(10)
