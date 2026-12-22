#!/bin/sh
# nvidia-driver — NVIDIA's graphics driver, in the version that fits this card and kernel (zyvon-driver)
#
# Debian 13's nvidia-driver (550, April 2025) does not build for newer
# kernels: it installed without a working module, kept the open driver off,
# and the PC had no graphics driver after a restart.
# 4: do not try other sources (they would install exactly that).
command -v zyvon-driver >/dev/null 2>&1 || exit 1
zyvon-driver install nvidia || exit 4
