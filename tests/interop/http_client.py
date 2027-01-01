"""Reads and writes a server of the Python standard library with FieldMock's own HTTP client.

uv run --no-project --python 3.13 --with pyyaml==6.0.3 python tests/interop/http_client.py target/debug/fieldmock
"""

import json
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote

from poller import Poller

values = {"/api/temperature": 21.5, "/api/온도": -7, "/api/running": True, "/api/label": "pump"}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def answer(self, status, body):
        data = json.dumps(body).encode()
        self.send_response(status)
        # One path answers in chunks, the others with a length.
        if self.path.endswith("label"):
            self.send_header("Transfer-Encoding", "chunked")
            self.end_headers()
            for part in (data[:3], data[3:]):
                self.wfile.write(b"%x\r\n%s\r\n" % (len(part), part))
            self.wfile.write(b"0\r\n\r\n")
        else:
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

    def do_GET(self):
        path = unquote(self.path)
        self.answer(200, {"value": values[path]}) if path in values else self.answer(404, {})

    def do_PUT(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        values[unquote(self.path)] = body["value"]
        self.answer(200, body)

    def log_message(self, *_):
        pass


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
points = [
    {"name": "temperature", "at": "/api/temperature", "type": "float32"},
    {"name": "count", "at": "/api/온도", "type": "int16"},
    {"name": "running", "at": "/api/running", "type": "bool"},
    {"name": "label", "at": "/api/label", "type": "string", "length": 8},
    {"name": "missing", "at": "/api/missing", "type": "bool"},
]
client = Poller({"family": "http", "points": points}, {"protocol": "http", "port": server.server_port})
client.expect({"temperature": "21.5", "count": "-7", "running": "true", "label": "pump", "missing": None})
client.write({"temperature": "-0.25", "count": "300", "running": "0", "label": "valve"})
assert values == {"/api/temperature": -0.25, "/api/온도": 300, "/api/running": False, "/api/label": "valve"}, values
print("ok")
