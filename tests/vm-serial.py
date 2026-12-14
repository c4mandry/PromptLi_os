#!/usr/bin/env python3
"""Drive an installed zyvon VM over its serial console (ttyS0).

   vm-serial.py <serial.sock> run  "<shell command>" [timeout]
   vm-serial.py <serial.sock> boot [timeout]       wait for the login prompt
   vm-serial.py <serial.sock> login

`run` logs in on ttyS0 when needed, runs the command under sh, prints its
output between markers and exits with the command's status. Far more
reliable than typing on the VGA console of a loaded host.
Login: $ZYVON_VM_USER / $ZYVON_VM_PASS (default zyvon / the user name).
"""
import os
import re
import socket
import sys
import time

SOCK, MODE = sys.argv[1], sys.argv[2]
# The installer removes the live account (zyvon/zyvon) from installed
# systems, so log in as the user the VM was installed with.
USER = os.environ.get("ZYVON_VM_USER", "zyvon")
PASS = os.environ.get("ZYVON_VM_PASS", USER)


class Serial:
    def __init__(self, path):
        self.s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.s.connect(path)
        self.s.settimeout(0.5)
        self.buf = ""

    def send(self, text):
        self.s.sendall(text.encode())

    def expect(self, pattern, timeout):
        rx = re.compile(pattern)
        end = time.time() + timeout
        while time.time() < end:
            m = rx.search(self.buf)
            if m:
                out, self.buf = self.buf[:m.end()], self.buf[m.end():]
                return out
            try:
                chunk = self.s.recv(65536)
                if chunk:
                    self.buf += chunk.decode("utf-8", "replace")
            except socket.timeout:
                pass
        raise TimeoutError(f"timeout waiting for {pattern!r}; tail: {self.buf[-400:]!r}")

    def login(self, timeout=180):
        self.send("\n")
        out = self.expect(r"(login: ?$|\$ ?$|> ?$|# ?$|MARK_READY)", timeout)
        if re.search(r"login: ?$", out):
            self.send(USER + "\n")
            self.expect(r"[Pp]assword: ?$", 30)
            self.send(PASS + "\n")
            time.sleep(3)
        # a plain POSIX shell with no prompt decoration (fish is edition 4's shell)
        self.send("exec sh\n")
        time.sleep(1)
        self.send("PS1='MARK_READY '; stty -echo\n")
        self.expect(r"MARK_READY $", 30)


ser = Serial(SOCK)
if MODE == "boot":
    ser.expect(r"login: ?$", float(sys.argv[3]) if len(sys.argv) > 3 else 240)
    print("login prompt reached")
elif MODE == "login":
    ser.login()
    print("logged in")
elif MODE == "run":
    cmd, timeout = sys.argv[3], float(sys.argv[4]) if len(sys.argv) > 4 else 120
    ser.login()
    ser.send(f"echo MARK_BEGIN; ( {cmd} ) 2>&1; echo MARK_END $?\n")
    out = ser.expect(r"MARK_END (\d+)", timeout)
    body = out.split("MARK_BEGIN", 1)[-1]
    rc = int(re.search(r"MARK_END (\d+)", body).group(1))
    print(body.rsplit("MARK_END", 1)[0].strip("\r\n"))
    sys.exit(rc)
