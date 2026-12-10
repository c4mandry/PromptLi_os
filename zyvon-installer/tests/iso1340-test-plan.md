# ISO 1.34.0 VM test plan (QMP keyboard + screendump, like previous rounds)
# Boot: qemu-system-x86_64 -enable-kvm -m 3072 -smp 2 \
#   -drive file=/var/tmp/iso-test/disk.qcow2,if=virtio \
#   -cdrom /var/tmp/output1340/promptli-os-1.34.0-amd64.iso -boot d \
#   -vga std -display none -qmp unix:/var/tmp/iso-test/qmp.sock,server=on,wait=off \
#   -netdev user,id=n0 -device virtio-net-pci,netdev=n0 -daemonize
#
# Steps (each verified by screendump + tesseract OCR):
#  1. Wait for login: (the ISO has no autologin)
#  2. Type promptli / promptli
#  3. fastfetch runs on login -> screendump shows promptLi OS 1.34.0
#  4. pkx --version            -> pkx 0.1.0
#  5. cat /etc/os-release      -> VARIANT_ID=edition-1, VERSION_ID=1.34.0
#  6. sudo promptli-install    -> TUI: pick disk (Enter), confirm hostname/user
#                                defaults, Start install (arrow to Install + Enter)
#  7. Screendump the Done screen -> "Installation complete"
#  8. Reboot (QMP system_reset, boot from disk)
#  9. Login promptli/promptli on the INSTALLED system
# 10. pkx install sl           -> installs via apt (proves pkx + networking)
# 11. pacman -S yay            -> AUR build end-to-end (x86_64->amd64 bridge)
# 12. yay -S pfetch            -> native AUR helper works
# 13. promptli-fast; fastfetch  -> shows "(fast)" suffix
