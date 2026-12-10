#!/usr/bin/env python3
"""QMP screendump: qmp_screendump.py SOCKET OUTPPM"""
import json
import socket
import sys

sock_path, out = sys.argv[1], sys.argv[2]
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.connect(sock_path)
s.settimeout(10)
s.recv(65536)
s.sendall(json.dumps({"execute": "qmp_capabilities"}).encode() + b"\n")
s.recv(65536)
s.sendall(json.dumps({"execute": "screendump", "arguments": {"filename": out}}).encode() + b"\n")
r = s.recv(65536)
print(r.decode())
