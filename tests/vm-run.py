#!/usr/bin/env python3
"""End-to-end VM test for a zyvon OS ISO.

   sudo python3 vm-run.py <iso> <workdir>

Flow: boot the ISO, log in (zyvon/zyvon), run the unattended installer,
reboot from the disk, log in, run the package-matrix commands, POST the
report to a host listener on 10.0.2.2:8090 (see vm-post-server.py), and
print the report.

Requires: qemu-system-x86_64 (KVM), the qmp_type/qmp_screendump helpers in
zyvon-installer/tests/, and ImageMagick `convert` for screenshots.
"""
import os
import subprocess
import sys
import time

ISO = sys.argv[1]
WORK = sys.argv[2]
TESTS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "zyvon-installer", "tests")
QMP_TYPE = os.path.join(TESTS, "qmp_type.py")
QMP_DUMP = os.path.join(TESTS, "qmp_screendump.py")
SOCK = os.path.join(WORK, "qmp.sock")
DISK = os.path.join(WORK, "disk.qcow2")
REPORT = "/var/tmp/vm-report.txt"

os.makedirs(WORK, exist_ok=True)

def sh(cmd, **kw):
    print("+", cmd if isinstance(cmd, str) else " ".join(cmd))
    subprocess.run(cmd, check=True, **kw)

def qemu(boot, cdrom):
    args = [
        "qemu-system-x86_64", "-enable-kvm", "-m", "3072", "-smp", "2",
        "-drive", f"file={DISK},if=virtio",
        "-vga", "std", "-display", "none",
        "-qmp", f"unix:{SOCK},server=on,wait=off",
        "-netdev", "user,id=n0", "-device", "virtio-net-pci,netdev=n0",
        "-boot", boot, "-daemonize",
    ]
    if cdrom:
        args += ["-cdrom", ISO]
    sh(args)

def type_text(text, sleep=2.0):
    sh([sys.executable, QMP_TYPE, SOCK, text])
    time.sleep(sleep)

def shot(name):
    out = os.path.join(WORK, name + ".ppm")
    sh([sys.executable, QMP_DUMP, SOCK, out])
    sh(["convert", out, out.replace(".ppm", ".png")])

def quit_vm():
    try:
        sh([sys.executable, QMP_TYPE, SOCK, " "], sleep=0.0)
    except Exception:
        pass
    try:
        import socket, json
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.connect(SOCK); s.settimeout(5)
        s.recv(65536)
        s.sendall(json.dumps({"execute": "quit"}).encode() + b"\n")
        time.sleep(3)
    except Exception:
        pass
    time.sleep(5)

def wait_boot(seconds=25):
    time.sleep(seconds)

# ── Phase 1: install from the ISO ───────────────────────────────────
if not os.path.exists(DISK):
    sh(["qemu-img", "create", "-f", "qcow2", DISK, "12G"])

qemu("d", cdrom=True)
wait_boot(30)
shot("01-boot")
type_text("zyvon", sleep=4)          # login
type_text("zyvon", sleep=8)          # password
shot("02-login")
# Not the published preset: edition 2 (sshd on) refuses that password.
type_text("sudo zyvon-install --disk vda --hostname testbox --user zyvon --password zyvon-test --no-swap --bios", sleep=2)
print("[*] installer launched; waiting…")
time.sleep(240)
shot("03-install")
type_text("y", sleep=5)              # answer a possible "reboot?" prompt
time.sleep(20)
shot("04-done")
quit_vm()

# ── Phase 2: boot the installed system ──────────────────────────────
qemu("c", cdrom=False)
wait_boot(40)
shot("05-boot-disk")
type_text("zyvon", sleep=4)
type_text("zyvon-test", sleep=10)
shot("06-login-disk")

# ── Phase 3: package matrix ─────────────────────────────────────────
commands = [
    ("sh -c 'echo ===ID; id; echo ===USERS; grep -E \"promptli|zyvun|zyvon\" /etc/passwd; echo ===OS; head -3 /etc/os-release' > /tmp/report.txt 2>&1", 5),
    ("sh -c 'echo ===PKX; pkx -V; echo ===APTPOL; pkx policy apt 2>/dev/null | head -2; echo ===LIST; pkx list --installed 2>/dev/null | head -2' >> /tmp/report.txt 2>&1", 10),
    ("sh -c 'echo ===APT; echo zyvon | sudo -S pkx install sl; command -v sl' >> /tmp/report.txt 2>&1", 90),
    ("sh -c 'echo ===AUR; echo zyvon | sudo -S pkx install pfetch; pfetch -v 2>&1 | head -1' >> /tmp/report.txt 2>&1", 120),
    ("sh -c 'echo ===YAY; echo zyvon | sudo -S pkx install yay; yay --version 2>/dev/null | tail -1' >> /tmp/report.txt 2>&1", 240),
    ("sh -c 'echo ===DEBGET; echo zyvon | sudo -S pkx install beszel-agent; command -v beszel-agent' >> /tmp/report.txt 2>&1", 180),
    # Native AUR: a -git C build that needs base-devel + headers + the
    # ncursesw overlay, an AUR->AUR dependency chain, and yay run by the
    # logged-in user resolving a Debian dependency (fzf) via zyvon-debian.
    ("sh -c 'echo ===AURGIT; echo zyvon | sudo -S pacman -S --noconfirm cmatrix-git >/tmp/aurgit.log 2>&1; command -v cmatrix || tail -5 /tmp/aurgit.log' >> /tmp/report.txt 2>&1", 300),
    ("sh -c 'echo ===AURCHAIN; echo zyvon | sudo -S pacman -S --noconfirm huetui >/tmp/aurchain.log 2>&1; command -v huetui || tail -5 /tmp/aurchain.log' >> /tmp/report.txt 2>&1", 180),
    ("sh -c 'echo ===YAYUSER; echo zyvon | sudo -S -v; yay -S --noconfirm --answerdiff None --answerclean None sysz >/tmp/yay.log 2>&1; command -v sysz fzf || tail -5 /tmp/yay.log' >> /tmp/report.txt 2>&1", 180),
    ("sh -c 'echo ===AURLIST; pacman -Qm; pacman -Qua; echo QUA=$?' >> /tmp/report.txt 2>&1", 30),
    ("sh -c 'echo ===FLAGS; pacman -Ql bash 2>/dev/null | head -1; pacman -Qe 2>/dev/null | head -2; pacman -T git; echo T=$?; pacman -Ss --names-only cowsay 2>/dev/null | head -2; echo zyvon | sudo -S pacman -Sy --noconfirm; echo SY=$?' >> /tmp/report.txt 2>&1", 60),
    ("sh -c 'echo ===AUTOPURGE; echo zyvon | sudo -S pkx autopurge -s 2>&1 | head -3' >> /tmp/report.txt 2>&1", 30),
    ("sh -c 'echo ===RM; echo zyvon | sudo -S pacman -Rns --noconfirm sl pfetch beszel-agent cmatrix-git; echo RM=$?' >> /tmp/report.txt 2>&1", 60),
    ("curl -s --data-binary @/tmp/report.txt http://10.0.2.2:8090/report", 10),
]
for cmd, wait in commands:
    type_text(cmd, sleep=wait)
shot("07-tests")
time.sleep(10)
quit_vm()

print("=" * 60)
if os.path.exists(REPORT):
    print(open(REPORT, "rb").read().decode("utf-8", "replace"))
else:
    print("no report received — check vm-post-server.py")
print("=" * 60)
print("screenshots:", os.listdir(WORK))
