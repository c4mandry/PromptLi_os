#!/usr/bin/env python3
"""Tiny POST collector: saves every POST body to /var/tmp/vm-report.txt.

The guest curls http://10.0.2.2:8090/report (QEMU user-mode networking maps
that to the host's loopback).
"""
import http.server
import sys

OUT = "/var/tmp/vm-report.txt"


class Handler(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        length = int(self.headers.get("Content-Length", 0))
        body = self.rfile.read(length)
        with open(OUT, "ab") as f:
            f.write(b"\n===== POST =====\n" + body)
        self.send_response(200)
        self.end_headers()

    def log_message(self, *a):
        pass


port = int(sys.argv[1]) if len(sys.argv) > 1 else 8090
open(OUT, "wb").close()
http.server.HTTPServer(("127.0.0.1", port), Handler).serve_forever()
