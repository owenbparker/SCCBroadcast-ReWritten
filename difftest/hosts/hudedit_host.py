"""A game HUD's web server reduced to what hudbuilder.hudedit answers (what every
SCC game HUD serves first in its handler), for the difference test of
scc_hudbuilder::hudedit (difftest/builder-hudedit*.json).

    SCCBE_DATA=<dir> python hudedit_host.py <SCCBE checkout> [port]
    (its data folder: <SCCBE_DATA>/game; prints the part status line when ready)
"""
import json
import os
import sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import urlparse

sys.path.insert(0, os.path.join(sys.argv[1], "apps", "hudbuilder"))
from hudbuilder import hudedit  # noqa: E402

PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 8786
DATA = os.path.join(os.environ["SCCBE_DATA"], "game")


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *a):
        pass

    def _go(self, method):
        if hudedit.handle(self, method, urlparse(self.path).path, DATA):
            return
        body = b'{"error": "not found"}'
        self.send_response(404)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self._go("GET")

    def do_POST(self):
        self._go("POST")

    def do_PUT(self):
        self._go("PUT")


httpd = ThreadingHTTPServer(("0.0.0.0", PORT), Handler)
httpd.daemon_threads = True
import threading  # noqa: E402
threading.Thread(target=httpd.serve_forever, daemon=True).start()
print("SCCBE-PART " + json.dumps({"ready": True, "port": PORT}), flush=True)
sys.stdin.read()   # (until the tester closes stdin)
httpd.shutdown()
