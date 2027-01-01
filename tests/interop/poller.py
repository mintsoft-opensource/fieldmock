"""Runs FieldMock's own client (fieldmock poll) against a server made by others. Writing needs a pseudo terminal."""

import os
import pathlib
import subprocess
import sys
import tempfile
import threading
import time

import yaml

if os.name == "nt":
    import winpty
else:
    import pty


class Poller:
    def __init__(self, plant, device):
        self.folder = tempfile.TemporaryDirectory()
        root = pathlib.Path(self.folder.name)
        (root / "maps").mkdir()
        (root / "maps/plc.yaml").write_text(yaml.safe_dump({"schema": 1, "id": "plc", "name": "PLC", **plant}))
        device = {"id": "plc", "name": "PLC", "map": "plc", "host": "127.0.0.1", "unitId": 1, **device}
        (root / "workspace.yaml").write_text(yaml.safe_dump({"schema": 1, "devices": [device]}))
        self.command = [os.path.abspath(sys.argv[1]), "poll", self.folder.name, "--device", "plc"]

    def expect(self, values):
        """Reads every point once. A value of None means the read must fail."""
        done = subprocess.run(self.command, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
        out = done.stdout
        print(out, done.stderr)
        rows = {parts[1]: line for line in out.splitlines() if len(parts := line.split()) > 2}
        for name, value in values.items():
            assert (" ! " in rows[name]) if value is None else (f" {value} " in rows[name]), (name, value, rows[name])

    def write(self, values):
        return self.write_windows(values) if os.name == "nt" else self.write_unix(values)

    def write_windows(self, values):
        # wide enough that no line wraps
        client = winpty.PtyProcess.spawn(self.command, dimensions=(200, 400))
        shown = []

        def drain():
            try:
                while True:
                    shown.append(client.read(4096))
            except EOFError:
                pass

        threading.Thread(target=drain, daemon=True).start()
        for name, value in values.items():
            client.write(f"write {name} {value}\r\n")
            time.sleep(0.3)
        client.write("q\r\n")
        end = time.monotonic() + 10
        while client.isalive():
            assert time.monotonic() < end, "the client did not end"
            time.sleep(0.05)
        return "".join(shown)

    def write_unix(self, values):
        main, side = pty.openpty()
        client = subprocess.Popen(self.command, stdin=side, stdout=side, stderr=side)

        shown = []

        def drain():
            while part := os.read(main, 4096):
                shown.append(part)

        # the client blocks when nobody reads the terminal
        threading.Thread(target=drain, daemon=True).start()
        for name, value in values.items():
            os.write(main, f"write {name} {value}\n".encode())
            time.sleep(0.3)
        os.write(main, b"q\n")
        client.wait(timeout=10)
        return b"".join(shown).decode(errors="replace")
