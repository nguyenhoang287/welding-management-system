"""Serve the published web app over HTTP, the way the server will.

`python -m http.server` is not a good enough stand-in: it does not do SPA
fallbacks, so a deep link such as /welders/1 would answer 404, and the check
would be testing the wrong thing. This serves the folder with the same rule
the real deployment uses — anything that is not a file is the app.
"""
import http.server
import os
import socketserver
import sys
from pathlib import Path

# Resolve to ABSOLUTE: the script also chdirs into the root below, and a
# relative directory would then be resolved a second time against the new
# working directory — serving ROOT/ROOT and answering 404 to everything.
ROOT = Path(sys.argv[1]).resolve()
PORT = int(sys.argv[2]) if len(sys.argv) > 2 else 5290


class SpaHandler(http.server.SimpleHTTPRequestHandler):
    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=str(ROOT), **kwargs)

    def do_GET(self):
        requested = (ROOT / self.path.split("?")[0].lstrip("/")).resolve()
        if self.path != "/" and not requested.exists():
            # A deep link: hand the app its own index and let the client route.
            self.path = "/index.html"
        return super().do_GET()

    def log_message(self, *args):
        pass


class Server(socketserver.ThreadingTCPServer):
    allow_reuse_address = True
    daemon_threads = True


os.chdir(ROOT)
with Server(("127.0.0.1", PORT), SpaHandler) as httpd:
    print(f"serving {ROOT} on http://127.0.0.1:{PORT}", flush=True)
    httpd.serve_forever()
