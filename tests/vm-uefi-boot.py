#!/usr/bin/env python3
"""UEFI end-to-end test of the edition 4 boot (direct boot + recovery window).

   sudo python3 tests/vm-uefi-boot.py <edition-4 iso> <workdir>

Needs OVMF (/usr/share/OVMF), KVM, ImageMagick `convert`, and
tests/vm-post-server.py listening on :8090 (reports land in
/var/tmp/vm-report.txt).

  1. boot the ISO on UEFI firmware, run the unattended installer
  2. boot the disk: hidden GRUB, zyvon-boot-sync arms a direct-boot trial
  3. reboot: the firmware must start the kernel directly (zyvon.direct=1)
  4. reboot holding "n" from power-on: the recovery menu must open on tty1
"""
import json
import os
import shutil
import socket
import subprocess
import sys
import time

ISO, WORK = sys.argv[1], sys.argv[2]
TESTS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "zyvon-installer", "tests")
QMP_TYPE = os.path.join(TESTS, "qmp_type.py")
QMP_DUMP = os.path.join(TESTS, "qmp_screendump.py")
SOCK = os.path.join(WORK, "qmp.sock")
DISK = os.path.join(WORK, "disk.qcow2")
CODE = "/usr/share/OVMF/OVMF_CODE_4M.fd"
VARS = os.path.join(WORK, "vars.fd")
REPORT = "/var/tmp/vm-report.txt"

os.makedirs(WORK, exist_ok=True)
os.environ.setdefault("QMP_TYPE_DELAY", "0.05")


def sh(cmd, check=True):
    print("+", cmd if isinstance(cmd, str) else " ".join(cmd), flush=True)
    return subprocess.run(cmd, check=check)


def qemu(cdrom):
    args = [
        "qemu-system-x86_64", "-enable-kvm", "-machine", "q35", "-m", "3072", "-smp", "2",
        "-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={CODE}",
        "-drive", f"if=pflash,format=raw,unit=1,file={VARS}",
        "-drive", f"file={DISK},if=virtio",
        "-vga", "std", "-display", "none",
        "-qmp", f"unix:{SOCK},server=on,wait=off",
        "-netdev", "user,id=n0", "-device", "virtio-net-pci,netdev=n0",
        "-daemonize",
    ]
    if cdrom:
        args += ["-cdrom", ISO]
    sh(args)
    time.sleep(1)


def qmp(*cmds):
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.connect(SOCK)
    s.settimeout(10)
    s.recv(65536)
    s.sendall(json.dumps({"execute": "qmp_capabilities"}).encode() + b"\n")
    s.recv(65536)
    for c in cmds:
        s.sendall(json.dumps(c).encode() + b"\n")
        s.recv(65536)
    s.close()


def key_event(down, key="n"):
    qmp({"execute": "input-send-event", "arguments": {"events": [
        {"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": key}}}]}})


def type_text(text, sleep=2.0):
    sh([sys.executable, QMP_TYPE, SOCK, text])
    time.sleep(sleep)


def shot(name):
    out = os.path.join(WORK, name + ".ppm")
    sh([sys.executable, QMP_DUMP, SOCK, out], check=False)
    sh(["convert", out, out.replace(".ppm", ".png")], check=False)


def quit_vm():
    try:
        qmp({"execute": "quit"})
    except OSError:
        pass
    time.sleep(4)


def login(wait=4):
    type_text("zyvon", sleep=3)
    type_text("zyvon", sleep=wait)


def report(tag, body, wait=25):
    # fish is edition 4's shell: everything runs inside sh -c '...'.
    type_text(f"sh -c '{{ echo ==={tag}; {body}; }} > /tmp/{tag}.txt 2>&1'", sleep=wait)
    type_text(f"curl -s --data-binary @/tmp/{tag}.txt http://10.0.2.2:8090/report", sleep=4)


STATUS = ("cat /proc/cmdline; echo zyvon | sudo -S -p \"\" zyvon-boot status; "
          "echo zyvon | sudo -S -p \"\" efibootmgr; systemd-analyze; "
          "systemctl is-active zyvon-boot-sync zyvon-bootkey; "
          "grep -E \"^GRUB_TIMEOUT\" /etc/default/grub")

# ── 1. install on UEFI ──────────────────────────────────────────────
if os.path.exists(DISK):
    os.remove(DISK)
sh(["qemu-img", "create", "-f", "qcow2", DISK, "14G"])
shutil.copy("/usr/share/OVMF/OVMF_VARS_4M.fd", VARS)
qemu(cdrom=True)
time.sleep(45)
shot("01-live")
login(wait=8)
type_text("sh -c 'test -d /sys/firmware/efi && echo UEFI-LIVE'", sleep=2)
type_text("sudo zyvon-install --disk vda --hostname t4 --user zyvon --password zyvon --no-swap", sleep=3)
type_text("zyvon", sleep=2)  # sudo password, if asked
print("[*] installing…", flush=True)
time.sleep(300)
shot("02-installed")
quit_vm()

# ── 2. first disk boot: hidden GRUB, trial armed ────────────────────
qemu(cdrom=False)
time.sleep(40)
shot("03-boot1")
login()
report("BOOT1", STATUS)
type_text("echo zyvon | sudo -S -p '' systemctl reboot", sleep=45)

# ── 3. second boot: direct from firmware ────────────────────────────
shot("04-boot2")
login()
report("BOOT2", STATUS)
type_text("echo zyvon | sudo -S -p '' systemctl reboot", sleep=1)

# ── 4. hold "n" from power-on: recovery menu ────────────────────────
t0 = time.time()
while time.time() - t0 < 25:          # typematic: re-send make codes
    try:
        key_event(True)
    except OSError:
        pass
    time.sleep(0.1)
key_event(False)
time.sleep(3)
shot("05-recovery")
type_text("", sleep=1)                # flush the typed n's
type_text("3", sleep=6)               # quick system check
shot("06-check")
type_text("", sleep=2)
type_text("1", sleep=6)               # continue to login
shot("07-after-recovery")
login()
report("BOOT3", "cat /proc/cmdline; journalctl -b -u zyvon-bootkey -u zyvon-recovery --no-pager | tail -15")
shot("08-final")
quit_vm()

print("=" * 60)
print(open(REPORT, "rb").read().decode("utf-8", "replace") if os.path.exists(REPORT) else "no report")
print("=" * 60)
print("screenshots in", WORK)
