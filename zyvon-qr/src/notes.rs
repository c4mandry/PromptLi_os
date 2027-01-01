//! Messages that are logged as errors or warnings on PCs where nothing is
//! wrong: quirks of the hardware and its firmware that the kernel works
//! around, drivers that announce themselves, services that miss something
//! nobody needs. They are kept (`zyvon-qr -t -y` lists them last, as notes),
//! but they are no errors of this boot.
//!
//! Whoever adds one: only what can be said about every PC that logs it. A
//! message that is harmless on one and the cause of trouble on another stays
//! an error.

use crate::log::WARNING;

/// `*` stands for anything (also for the stars of the kernel's "*ERROR*").
fn like(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    let Some(mut rest) = text.strip_prefix(parts.next().unwrap_or("")) else { return false };
    let parts: Vec<&str> = parts.collect();
    let Some((last, middle)) = parts.split_last() else { return rest.is_empty() };
    for p in middle {
        match rest.find(p) {
            Some(at) => rest = &rest[at + p.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

/// Is this message only a note? `text` may have several lines; the first one
/// says what it is about.
pub fn is(source: &str, prio: u8, text: &str) -> bool {
    let text = text.trim_start().lines().next().unwrap_or("").trim_end();
    if source == "kernel" { kernel(prio, text) } else { service(source, text) }
}

// ── The kernel ────────────────────────────────────────────────────

/// Kernel warnings (not errors) are mostly remarks: "applying quirks", "TSC
/// synchronization", a driver's greeting. One that tells of trouble says so
/// with one of these, where a word begins ("fault", not "default").
const TROUBLE: &[&str] = &[
    "error", "fail", "corrupt", "not properly", "timeout", "timed out", "time out", "cannot", "can't", "can not",
    "could not", "couldn't", "did not", "didn't", "unable", "warning:", "bug:", "oops", "fault", "pagefault", "segfault",
    "hung", "hang", "stall", "lockup", "lost", "abort", "reset", "overheat", "throttl", "temperature", "critical",
    "drop", "no space", "out of memory", "oom", "kill", "damag", "degraded", "broken", "bad", "dead", "deny", "denied",
    "refus", "reject", "not respon", "no respon", "not ready", "unresponsive", "over-current", "overcurrent", "voltage",
    "undervoltage", "i/o ", "read-only", "readonly", "mismatch", "exceed", "overflow", "overrun", "underrun", "panic",
    "recover", "inconsisten", "unclean", "disconnect", "uncorrect", "died", "crash", "trap", "dirty", "invalid opcode",
    "please run", "run chkdsk", "use chkdsk",
];

/// Disks, file systems and memory: each of their warnings counts unless it is
/// listed below.
const PRECIOUS: &[&str] = &[
    "BTRFS *", "EXT*-fs *", "XFS *", "FAT-fs *", "exFAT-fs *", "ntfs*", "F2FS-fs *", "JBD2: *", "md: *", "md/*",
    "bcache: *", "device-mapper: *", "EDAC *",
];

/// Does a word of `text` (in small letters) begin with `with`?
fn word(text: &str, with: &str) -> bool {
    text.match_indices(with).any(|(at, _)| !text[..at].ends_with(|c: char| c.is_ascii_alphanumeric()))
}

/// The PC's firmware (BIOS/UEFI) has a mistake, and the kernel goes on without
/// that part. Nearly every PC has some.
const FIRMWARE: [&str; 3] = ["[Firmware Bug]", "[Firmware Warn]", "[Firmware Info]"];

fn kernel(prio: u8, text: &str) -> bool {
    if FIRMWARE.iter().any(|f| text.contains(f)) || KERNEL.iter().any(|p| like(p, text)) {
        return true;
    }
    if prio < WARNING {
        return false;
    }
    if KERNEL_WARNINGS.iter().any(|p| like(p, text)) {
        return true;
    }
    if PRECIOUS.iter().any(|p| like(p, text)) {
        return false;
    }
    let low = text.to_ascii_lowercase();
    !TROUBLE.iter().any(|w| word(&low, w))
}

/// Whatever their level.
const KERNEL: &[&str] = &[
    // The firmware's ACPI tables: parts that refer to something missing.
    "ACPI Error: *", "ACPI BIOS Error *", "ACPI Warning: *", "ACPI BIOS Warning *", "ACPI Exception: *",
    "ACPI: *: failed to evaluate _DSM*", "ACPI: OSL: *",
    // An interrupt that nobody wants, from the firmware (AMD laptops)
    "*common_interrupt: * No irq handler for vector", "do_IRQ: * No irq handler for vector",
    "..MP-BIOS bug: 8254 timer not connected to IO-APIC",
    // Switched off in the PC's setup, or not for this processor
    "*SGX disabled *by BIOS*", "*VMX (outside TXT) disabled by BIOS*", "kvm*: *disabled *bios*", "kvm*: *disabled by BIOS*",
    "kvm: support for '*' disabled by bios", "kvm: already loaded *", "kvm_intel: VMX not *", "kvm_amd: SVM not *",
    // Facts about the processor
    "RETBleed: *", "Spectre V2 : *", "* CPU bug present and SMT on, *",
    "AMD-Vi: Unable to read/write to IOMMU perf counter*", "*: AMD-Vi: Unable to read/write to IOMMU perf counter*",
    // The keys in the firmware's Secure Boot lists; some have a form or a
    // copy too many
    "integrity: *", "blacklist: *", "ima: *", "evm: *", "Problem loading in-kernel X.509 certificate *",
    // The security chip and the processor's own one, which zyvon does not use
    "tpm tpm*: *", "tpm_crb *", "tpm_tis*", "platform MSFT0101:*: failed to claim resource *",
    "acpi MSFT0101:*: platform device creation failed: *", "ccp *: *",
    // The kernel's own log of permissions was too short for a moment
    "audit: *",
    // No keyboard or mouse with a round plug
    "i8042: No controller found*", "i8042: PNP: *", "i8042: Can't read CTR while initializing i8042",
    "i8042: Warning: Keylock active", "i8042: probe of i8042 failed with error -5",
    "i8042 i8042: probe with driver i8042 failed with error -5",
    // USB sticks and card readers do not say how they cache
    "sd *: [*] No Caching mode page *", "sd *: [*] Asking for cache data failed", "sd *: [*] Assuming drive cache: *",
    "sd *: [*] Incomplete mode parameter data",
    // A diskette drive without a diskette (most virtual machines have one)
    "*I/O error, dev fd0, sector *", "Buffer I/O error on dev fd0, *", "floppy*: *",
    // USB-C: the port's controller answers late or not at all; it still
    // charges and connects. On RTX 20 cards it hangs on the card.
    "ucsi_acpi *", "ucsi_ccg *", "nvidia-gpu *: i2c timeout error *", "i2c i2c-*: Failed to register i2c client ucsi_ccg *",
    // Hubs inside a USB controller without a port of that speed
    "hub *: config failed, hub doesn't have any ports! *",
    // systemd leaves the guard that ends a PC that hangs on while it shuts
    // down; the board's own guard is often switched off in its setup
    "watchdog: watchdog*: watchdog did not stop!", "sp5100-tco *: *",
    // Keyboards, mice and headsets with an extra part that has no keys, and
    // the questions about a Logitech receiver's sleeping devices
    "*couldn't find an input interrupt endpoint", "logitech-djreceiver *: *", "logitech-hidpp-device *: *",
    "power_supply *: driver failed to report *",
    // Disks that do not know a question, and card readers newer than the driver
    "ata*: Read log * page * failed, Emask *", "ata*: failed to enable AA *", "ses *: *",
    "mmc*: Unknown controller version *", "sdhci*: Invalid iomem size*",
    "nvme nvme*: failed to set APST feature *", "ufshcd *: Undefined ref clk gating wait time, use default *",
    // Parts that come later, that the firmware does not describe, or that
    // are not in this PC (sensors of laptops that turn their picture)
    "*: Failed to translate GPIO pin * to IRQ, err -517", "proc_thermal* *: error: proc_thermal_add, will continue",
    "pcieport *: *RP PIO log size * is invalid", "spi-nor spi*: unrecognized JEDEC id bytes: *",
    "intel-lpss *: probe with driver intel-lpss failed with error -16", "intel-lpss: probe of * failed with error -16",
    "i2c_designware *: Unknown Synopsys component type: 0xffffffff", "pcie_mp2_amd *: *",
    "intel_ish_ipc *: *imed out waiting for FW-initiated reset", "intel_ish_ipc *: ISH: hw start failed.",
    // Sound: a graphics card's or a webcam's sound chip without the part
    "snd_hda_intel *: no codecs found!", "*usb *: * cannot get *", "usb *: cannot get *", "usb *: * cannot set freq *",
    "hdaudio hdaudio*: Unable to configure, disabling",
    // Bluetooth: optional parts of the standard
    "Bluetooth: hci*: unexpected event for opcode *", "Bluetooth: hci*: Malformed MSFT vendor event*",
    "Bluetooth: hci*: Reading supported features failed *", "Bluetooth: hci*: No support for _PRR ACPI method*",
    "Bluetooth: hci*: Failed to read codec capabilities *", "Bluetooth: hci*: * packet for unknown connection handle *",
    "Bluetooth: hci*: unexpected cc 0x* length: *",
    // Webcams that do not know all the controls they list
    "*Failed to query (GET_*) UVC control *",
    // Touchpads that wake the PC up without saying anything
    "i2c_hid_acpi *: i2c_hid_get_input: incomplete report *", "int3472-discrete *: INT3472 seems to have no dependents.",
    // Files a driver would like and does not need
    "firmware_class: See https://wiki.debian.org/Firmware *",
    "*firmware*load*iwl-debug-yoyo.bin*", "*firmware*load*iwlwifi-*.ucode*(-2)", "*Direct firmware load for iwlwifi-*.ucode failed with error -2",
    "*firmware*load*ath1*/cal-*", "*firmware*load*ath1*/pre-cal-*", "*firmware*load*ath1*/firmware-*.bin*",
    "*firmware*load*ath9k_htc/htc_*", "*firmware*load*brcm/brcmfmac*", "*firmware*load*rtl_bt/*_config*.bin*",
    "*firmware*load*rtw89/*_fw-*.bin*", "iwlwifi *: BIOS contains WGDS but no WRDS",
    // Graphics: what the driver looks for in turn, or does without; and the
    // one flicker while it takes the screen over from the firmware
    "i915 *: [drm] *ERROR* *FIFO underrun*", "i915 *: [drm] *ERROR* Failed to write source OUI",
    "kfd kfd: *", "amdgpu *: *SECUREDISPLAY: *", "amdgpu *: *Secure display: *", "amdgpu *: *psp gfx command LOAD_TA(*) failed *",
    "amdgpu *: *psp gfx command INVOKE_CMD(*) failed *", "nouveau *: bus: MMIO read of * FAULT at * [ * ]",
    // One question to a DisplayPort monitor without an answer: the kernel asks
    // up to 32 times and says "*ERROR*" itself when nothing comes. And what
    // only changing the clocks of an old card by hand would need.
    "nouveau *: gsp: cli:* obj:* ctrl cmd:0x00731341 failed: *", "nouveau *: volt: couldn't find speedo value, *",
    // Virtual machines
    "vmwgfx *: [drm] *ERROR* vmwgfx seems to be running on an unsupported hypervisor*",
    "vmwgfx *: [drm] *ERROR* This configuration is likely broken*",
    "vmwgfx *: [drm] *ERROR* Please switch to a supported graphics device*",
    "piix4_smbus *: SMBus *", "piix4_smbus *: Host SMBus controller not enabled*",
    "*Cannot request framebuffer, boot fb still active?",
    // Parts of a laptop maker's driver on a model without them
    "dell_smbios: Unable to run on non-Dell system", "dell_wmi*: *not supported*", "hp_wmi: *", "hp-wmi *",
    "intel-hid *: failed to enable HID power button", "asus_wmi: failed to register LPS0 sleep handler*",
    "msi_wmi: This machine doesn't have *",
    "ideapad_acpi *: * not available", "thinkpad_acpi: Error probing battery 2", "thinkpad_acpi: Disabling *",
    "thinkpad_acpi: *HKEY event*", "thinkpad_acpi: Unsupported brightness interface*",
];

/// Only as warnings: the same text at a graver level is trouble.
const KERNEL_WARNINGS: &[&str] = &[
    // The power saving of a chip's link is left to the firmware
    "*: can't * ASPM; OS doesn't have ASPM control",
    // The board's interrupt table has holes
    "*: can't derive routing for PCI INT *", "*: PCI INT *: *", "platform eisa.0: *annot allocate resource for *",
    // A disk plug with nothing in it
    "ata*: failed to resume link (SControl *)",
    // The link to a card repeated something, and it arrived
    "*AER: *orrected error*", "*PCIe Bus Error: severity=Corrected*", "*:   device [*] error status/mask=*",
    // A sensor that does not answer
    "thermal thermal_zone*: failed to read out thermal zone (*)",
    // Programs that ask the kernel the old way
    "warning: `*' uses *",
    // An image that was written to a larger disk, as on a live USB stick
    "GPT:Primary header thinks Alt. header is not at the end of the disk.", "GPT:Alternate GPT header not at the end of the disk.",
    "GPT:* != *", "GPT: Use GNU Parted to correct GPT errors.",
    "psmouse serio*: Failed to *", "atkbd serio*: Failed to *",
    // It asks another way from then on
    "snd_hda_intel *: azx_get_response timeout, switching to polling mode: *", "sdhci-*: failed to setup card detect gpio",
    "i801_smbus *: *", "lpc_ich *: *", "mei* *: *", "*: Direct firmware load for *.hcd failed with error -2",
    // A patch for Realtek's 5 and 10 Gbit/s USB adapters that nobody has
    // published; they work without it
    "*rtl_nic/rtl8157-1.fw*", "*rtl_nic/rtl8159-1.fw*",
    // The firmware set up the processors' memory types and clocks unevenly;
    // the kernel evens them out
    "mtrr: your CPUs had inconsistent *", "mtrr: probably your BIOS *", "*_set_huge: Cannot satisfy *",
    "*TSC found unstable after boot*", "tsc: *",
    // Looking for a fan that this model does not have
    "asus_wmi: fan_curve_get_factory_default (*) failed: *",
    // A weakness of the processor, for which its maker has an update
    "Speculative Return Stack Overflow: *",
    "Bluetooth: hci*: Bad flag given *", "Bluetooth: hci*: CSR: Couldn't suspend the device for our Barrot *",
    // A program that slows itself down
    "x86/split lock detection: *", "NOHZ tick-stop error: *",
    // Drives: the first question to one that has just got power, and a way
    // of saving power that one does not know
    "*: Power-on or device reset occurred", "ata*: LPM support broken, forcing max_power",
    // Remarks of a file system and of the disks' layer
    "FAT-fs (*): utf8 is not a recommended IO charset for FAT filesystems*",
    "device-mapper: core: CONFIG_IMA_DISABLE_HTABLE is disabled.*",
];

// ── Everything else ───────────────────────────────────────────────

/// (who, what); the first part is a name without ".service", or `*`.
const SERVICES: &[(&str, &str)] = &[
    // A setting that is empty unless somebody fills it in
    ("*", "*: Referenced but unset environment variable evaluates to an empty string: *"),
    ("*", "*: ConfigurationDirectory '*' already exists but the mode is different. *"),
    // Remarks about the writing of a package's files; systemd reads on
    ("systemd", "/*/systemd/*:*: *"),
    ("systemd", "Configuration file /* is marked *Proceeding anyway."),
    ("systemd", "*Invalid DMI field header.*"),
    ("systemd", "*.service: Unit uses KillMode=none. *"),
    ("systemd", "*: Unit configured to use KillMode=none. *"),
    ("systemd", "Unit * does not have a native systemd unit file*"),
    ("systemd-sysv-generator", "*"),
    ("systemd-udevd", "/*.rules:*"),
    ("systemd-tmpfiles", "/*.conf:*: Duplicate line for path *"),
    ("systemd-tmpfiles", "/*.conf:*: Line references path below legacy directory *"),
    ("systemd-sysctl", "Couldn't write '*' to '*', ignoring: No such file or directory"),
    ("systemd-sysusers", "/*.conf:*: *, ignoring*"),
    // In a virtual machine: its line to the host is not there
    ("systemd-ssh-generator", "*AF_VSOCK*"),
    ("*", "/usr/lib/systemd/system-generators/systemd-ssh-generator failed with exit status 1."),
    // and this one goes while the PC is on, when zyvon's update switches it off
    ("systemd", "sshd-unix-local.socket: Socket unit configuration has changed *"),
    ("systemd", "sshd-vsock.socket: Socket unit configuration has changed *"),
    // A sound card that has no saved volume yet
    ("systemd-udevd", "*: Process '/usr/sbin/alsactl * restore *' failed with exit code 99."),
    // The PC was switched off without being shut down; the log begins anew
    ("systemd-journald", "File * corrupted or uncleanly shut down, renaming and replacing."),
    ("systemd-journald", "Journal file * is truncated, ignoring file."),
    ("systemd-resolved", "Using degraded feature set *"),
    // A program asked for a service that is not installed
    ("dbus-broker-launch", "Activation request for '*' failed*"),
    ("dbus-broker", "Activation request for '*' failed*"),
    ("dbus-broker-launch", "Service file '*' is not named after the D-Bus name *"),
    ("dbus-broker-launch", "Ignoring duplicate name '*' in service file *"),
    ("dbus-broker-launch", "Policy to allow eavesdropping in *"),
    ("dbus-broker-launch", "Invalid *-name in /* +*: *"),
    // Bluetooth: headset and hearing aid profiles that need other hardware,
    // and a radio that is switched off
    ("bluetooth", "*System does not support * plugin"),
    ("bluetooth", "*Sap driver initialization failed."),
    ("bluetooth", "sap-server: Operation not permitted (1)"),
    ("bluetooth", "Failed to set mode: Blocked through rfkill *"),
    ("avahi-daemon", "WARNING: No NSS support for mDNS detected, *"),
    // Debian's copy of a file that systemd-resolved wrote
    ("postfix", "*warning: not owned by root: /var/spool/postfix/etc/resolv.conf"),
    // A CD drive that does not know every question
    ("udisks2", "Error probing device: Error sending ATA command IDENTIFY * DEVICE to '/dev/*"),
];

fn service(source: &str, text: &str) -> bool {
    let name = source.strip_suffix(".service").unwrap_or(source);
    SERVICES.iter().any(|(who, what)| (*who == "*" || *who == name) && like(what, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        assert!(like("abc", "abc") && !like("abc", "abcd") && !like("abc", "ab"));
        assert!(like("a*c", "ac") && like("a*c", "abbbc") && !like("a*c", "acb"));
        assert!(like("*b*", "abc") && like("*", "") && !like("a*a", "a"));
        assert!(like("x *: y *: z", "x 1: y 2: z") && !like("x *: y *: z", "x 1: z"));
        // An end that comes twice
        assert!(like("*failed", "it failed and failed"));
    }

    #[test]
    fn a_healthy_pcs_kernel() {
        for (prio, text) in [
            (4, "hid-generic 0003:256C:2003.0003: unsupported Resolution Multiplier 0"),
            (4, "hid-generic 0003:256C:2003.0003: hid_field_extract() called with n (88) > 32! (swapper/0)"),
            (4, "ata8.00: Model 'SanDisk SD9SN8W-128G-1006', rev 'X6107006', applying quirks: maxtrim128m"),
            (4, "asus_wmi: failed to register LPS0 sleep handler in asus-wmi"),
            (4, "asus_wmi: fan_curve_get_factory_default (0x00110032) failed: -19"),
            (3, "msi_wmi: This machine doesn't have neither MSI-hotkeys nor backlight through WMI"),
            (4, "nvidia: loading out-of-tree module taints kernel."),
            (4, "NVRM: loading NVIDIA UNIX Open Kernel Module for x86_64  620.70.10  Release Build  (root@pc)"),
            (3, "integrity: Problem loading X.509 certificate -65"),
            (4, "TSC synchronization [CPU#0 -> CPU#1]:"),
            (4, "Measured 3277906 cycles TSC warp between CPUs, turning off TSC clock."),
            (4, "wmi_bus wmi_bus-PNP0C14:01: [Firmware Bug]: WMSK method block execution control method not found"),
            (4, "amdgpu 0000:03:00.0: amdgpu: psp gfx command LOAD_TA(0x1) failed and response status is (0x7)"),
            (4, "kauditd_printk_skb: 97 callbacks suppressed"),
            (4, "warning: `ThreadPoolForeg' uses wireless extensions which will stop working for Wi-Fi 7 hardware; use nl80211"),
            (4, "blacklist: Duplicate blacklisted hash bin:47cc0e"),
            (4, "r8169 0000:02:00.0: can't disable ASPM; OS doesn't have ASPM control"),
            (3, "sd 8:0:0:0: [sde] No Caching mode page found"),
            (3, "sd 8:0:0:0: [sde] Assuming drive cache: write through"),
            (3, "ACPI BIOS Error (bug): Could not resolve symbol [\\_SB.PCI0.XHC.RHUB.HS11], AE_NOT_FOUND (20240827/psargs-332)"),
            (3, "ACPI Error: Aborting method \\_SB.PC00.LPCB.EC0._Q9F due to previous error (AE_NOT_FOUND) (20240827/psparse-529)"),
            (3, "x86/cpu: SGX disabled or unsupported by BIOS."),
            (3, "ucsi_acpi USBC000:00: PPM init failed (-110)"),
            (0, "__common_interrupt: 1.55 No irq handler for vector"),
            (4, "pcieport 0000:00:1c.5: PCIe Bus Error: severity=Corrected, type=Physical Layer, (Receiver ID)"),
            (4, "pcieport 0000:00:1c.5:   device [8086:9d15] error status/mask=00000001/00002000"),
            (4, "FAT-fs (sda1): utf8 is not a recommended IO charset for FAT filesystems, filesystem will be case sensitive!"),
            (4, "RAX: 0000000000000000 RBX: ffff9f8a41c8e000 RCX: 0000000000000027"),
            (3, "Buffer I/O error on dev fd0, logical block 0, async page read"),
            (4, "Unstable clock detected, switching default tracing clock to \"global\""),
            (4, "clocksource: Marking clocksource tsc unstable due to inter CPU skew"),
            (4, "clocksource:       CPUs 1,3 behind CPU 0 for clocksource tsc."),
            (4, "clocksource:         CPU 1 check durations 1212ns - 1919ns for clocksource tsc."),
            (4, "block device autoloading is deprecated and will be removed."),
            (4, "amd_pstate: The CPPC feature is supported but currently disabled by the BIOS."),
            (4, "amd_pstate: the _CPC object is not present in SBIOS or ACPI disabled"),
            (4, "device-mapper: core: CONFIG_IMA_DISABLE_HTABLE is disabled. Duplicate IMA measurements will not be recorded in the IMA log."),
            (4, "kvm: SMP vm created on host with unstable TSC; guest TSC will not be reliable"),
            (4, "hrtimer: interrupt took 5170 ns"),
            (4, "mtrr: your CPUs had inconsistent fixed MTRR settings"),
            (4, "i8042: PNP: PS/2 appears to have AUX port disabled, if this is incorrect please boot with i8042.nopnp"),
            (4, "Bluetooth: hci0: HCI LE Coded PHY feature bit is set, but its usage is not supported."),
            (4, "pmd_set_huge: Cannot satisfy [mem 0xf8000000-0xf8200000] with a huge-page mapping due to MTRR override."),
            (4, "acpi PNP0C14:02: duplicate WMI GUID 05901221-D566-11D1-B2F0-00A0C9062910 (first instance was on PNP0C14:01)"),
            (4, "nvme nvme0: missing or invalid SUBNQN field."),
            (4, "sd 6:0:0:0: Power-on or device reset occurred"),
            (4, "ata3.00: LPM support broken, forcing max_power"),
            (4, "Decoding supported only on Scalable MCA processors."),
            (2, "watchdog: watchdog0: watchdog did not stop!"),
            (3, "usb 1-6: Failed to query (GET_DEF) UVC control 5 on unit 1: -75 (exp. 1)."),
            (4, "tsc: Unable to calibrate against PIT"),
            (4, "Speculative Return Stack Overflow: WARNING: See https://kernel.org/doc/html/latest/admin-guide/hw-vuln/srso.html for mitigation options."),
            (4, "aacraid 0000:3b:00.0: can't disable ASPM; OS doesn't have ASPM control"),
            (3, "kvm_intel: VMX not supported by CPU 0"),
            (3, "kvm_amd: SVM not supported by CPU 3"),
            (3, "sp5100-tco sp5100-tco: Watchdog hardware is disabled"),
            (3, "usbhid 1-4:1.1: couldn't find an input interrupt endpoint"),
            (3, "logitech-hidpp-device 0003:046D:4082.0007: Couldn't get wheel multiplier (error -110)"),
            (3, "power_supply hidpp_battery_0: driver failed to report `capacity' property: -11"),
            (3, "ata1.00: Read log 0x00 page 0x00 failed, Emask 0x1"),
            (3, "ses 6:0:0:0: Failed to get diagnostic page 0x1"),
            (3, "mmc0: Unknown controller version (5). You may experience problems."),
            (3, "sdhci-pci 0000:03:00.0: Invalid iomem size. You may experience problems."),
            (3, "amd_gpio AMDI0030:00: Failed to translate GPIO pin 0x0000 to IRQ, err -517"),
            (3, "proc_thermal_pci 0000:00:04.0: error: proc_thermal_add, will continue"),
            (3, "usb 1-7: 1:1: cannot set freq 48000 to ep 0x82"),
            (3, "Bluetooth: hci0: SCO packet for unknown connection handle 257"),
            (3, "Bluetooth: hci0: Failed to read codec capabilities (-22)"),
            (4, "Bluetooth: hci0: Bad flag given (0x1) vs supported (0x0)"),
            (3, "iwlwifi 0000:00:14.3: BIOS contains WGDS but no WRDS"),
            (4, "ath10k_pci 0000:03:00.0: firmware: failed to load ath10k/QCA6174/hw3.0/firmware-5.bin (-2)"),
            (4, "[drm] Cannot request framebuffer, boot fb still active?"),
            (3, "platform MSFT0101:00: failed to claim resource 1: [mem 0xfed40000-0xfed40fff]"),
            (3, "acpi MSFT0101:00: platform device creation failed: -16"),
            (3, "ccp 0000:07:00.2: tee: ring init command failed (0x00000010)"),
            (3, "nvme nvme0: failed to set APST feature (2)"),
            (3, "ufshcd 0000:00:12.5: Undefined ref clk gating wait time, use default 255us"),
            (3, "pcieport 0000:00:07.0: DPC: RP PIO log size 0 is invalid"),
            (3, "spi-nor spi0.0: unrecognized JEDEC id bytes: ff ff ff ff ff ff"),
            (3, "intel-lpss 0000:00:19.2: probe with driver intel-lpss failed with error -16"),
            (3, "i2c_designware AMDI0010:03: Unknown Synopsys component type: 0xffffffff"),
            (3, "pcie_mp2_amd 0000:03:00.7: amd_sfh_hid_client_init failed err -95"),
            (3, "intel_ish_ipc 0000:00:13.0: [ishtp-ish]: Timed out waiting for FW-initiated reset"),
            (3, "intel_ish_ipc 0000:00:13.0: ISH: hw start failed."),
            (3, "Bluetooth: hci0: unexpected cc 0x0c12 length: 2 < 3"),
            (4, "Bluetooth: hci0: CSR: Couldn't suspend the device for our Barrot 8041a02 receive-issue workaround"),
            (3, "i915 0000:00:02.0: [drm] *ERROR* CPU pipe A FIFO underrun"),
            (4, "snd_hda_intel 0000:00:1f.3: azx_get_response timeout, switching to polling mode: last cmd=0x208f8100"),
            (4, "sdhci-pci 0000:00:1e.6: failed to setup card detect gpio"),
            (3, "nouveau 0000:01:00.0: gsp: cli:0xc1d00002 obj:0x00730000 ctrl cmd:0x00731341 failed: 0x0000ffff"),
            (3, "nouveau 0000:01:00.0: volt: couldn't find speedo value, volting not possible"),
            (4, "r8152 2-1:1.0: Direct firmware load for rtl_nic/rtl8157-1.fw failed with error -2"),
            (4, "r8152 2-1:1.0: unable to load firmware patch rtl_nic/rtl8157-1.fw (-2)"),
            (4, "x86/split lock detection: #DB: game.exe/4711 took a bus_lock trap at address: 0x7f1c2d3e4f50"),
        ] {
            assert!(is("kernel", prio, text), "{text}");
        }
    }

    #[test]
    fn real_trouble_stays() {
        for (prio, text) in [
            (3, "I/O error, dev sda, sector 81923 op 0x0:(READ) flags 0x80700 phys_seg 1 prio class 2"),
            (3, "Buffer I/O error on dev sda1, logical block 0, async page read"),
            (3, "ata1.00: exception Emask 0x0 SAct 0x0 SErr 0x0 action 0x0"),
            (4, "FAT-fs (sdd1): Volume was not properly unmounted. Some data may be corrupt. Please run fsck."),
            (4, "EXT4-fs (sda2): warning: mounting fs with errors, running e2fsck is recommended"),
            (2, "EXT4-fs error (device sda2): ext4_lookup:1787: inode #131073: comm ls: deleted inode referenced"),
            (3, "usb 1-4: device descriptor read/64, error -71"),
            (3, "[drm:nv_drm_atomic_commit [nvidia_drm]] *ERROR* [nvidia-drm] [GPU ID 0x00000100] Flip event timeout on head 0"),
            (4, "nvme nvme0: I/O tag 12 (100c) opcode 0x2 (I/O Cmd) QID 3 timeout, aborting req_op:READ(0) size:4096"),
            (4, "WARNING: CPU: 3 PID: 123 at drivers/gpu/drm/drm_mode_object.c:45 drm_mode_object_add+0x80/0x90 [drm]"),
            (1, "BUG: kernel NULL pointer dereference, address: 0000000000000008"),
            (4, "Oops: general protection fault, probably for non-canonical address 0xdead000000000100: 0000 [#1] SMP"),
            (3, "Out of memory: Killed process 4711 (firefox) total-vm:1234kB"),
            (2, "CPU3: Core temperature is above threshold, cpu clock is throttled (total events = 1)"),
            (3, "mce: [Hardware Error]: CPU 2: Machine Check: 0 Bank 5: bea0000000000108"),
            (3, "pcieport 0000:00:1c.5: PCIe Bus Error: severity=Uncorrectable (Fatal), type=Transaction Layer, (Requester ID)"),
            (4, "iwlwifi 0000:00:14.3: Direct firmware load for iwlwifi-gl-c0-fm-c0-90.pnvm failed with error -2"),
            (3, "NVRM: GPU 0000:01:00.0: RmInitAdapter failed! (0x22:0x56:884)"),
            (3, "nouveau 0000:01:00.0: gsp: Failed to load required firmware for device."),
            (3, "nouveau 0000:01:00.0: probe with driver nouveau failed with error -2"),
            (3, "nouveau 0000:01:00.0: [drm] *ERROR* DP-5: invalid native reply 0x03"),
            (3, "nouveau 0000:01:00.0: gsp: cli:0xc1d00002 obj:0xc1d0c000 ctrl cmd:0x00800201 failed: 0x00000056"),
            (4, "r8152 2-1:1.0: unable to load firmware patch rtl_nic/rtl8156b-2.fw (-2)"),
            (4, "BTRFS warning (device sda2): csum failed root 5 ino 257 off 0"),
            (4, "EDAC MC0: 1 CE Cannot decode normalized address on mc#0csrow#0channel#0"),
            (4, "xhci_hcd 0000:00:14.0: xHCI host controller not responding, assume dead"),
            (4, "usb 1-4: USB disconnect while busy"),
            (4, "ntfs3(sdb1): volume is dirty and \"force\" flag is not set!"),
            (4, "XFS (sdb1): Metadata has LSN (1:2) ahead of current LSN (1:1). Please unmount and run xfs_repair"),
            (4, "device-mapper: thin: 253:4: reached low water mark for data device: sending event."),
            (1, "thinkpad_acpi: THERMAL EMERGENCY: battery is extremely hot!"),
        ] {
            assert!(!is("kernel", prio, text), "{text}");
        }
    }

    #[test]
    fn services() {
        for (source, text) in [
            ("bluetooth.service", "bluetooth.service: ConfigurationDirectory 'bluetooth' already exists but the mode is different. (File system: 755 ConfigurationDirectoryMode: 555)"),
            ("smartmontools.service", "smartmontools.service: Referenced but unset environment variable evaluates to an empty string: smartd_opts"),
            ("systemd", "/usr/lib/systemd/system/foo.service:12: Unknown key 'Frob' in section [Service], ignoring."),
            ("systemd-sysv-generator", "SysV service '/etc/init.d/sddm' lacks a native systemd unit file, automatically generating a unit file for compatibility."),
            ("systemd-sysctl", "Couldn't write '1' to 'kernel/unprivileged_userns_clone', ignoring: No such file or directory"),
            ("systemd-udevd", "/usr/lib/udev/rules.d/90-alsa-restore.rules:18 GOTO=\"alsa_restore_std\" has no matching label, ignoring."),
            ("systemd-journald", "File /var/log/journal/ab/system.journal corrupted or uncleanly shut down, renaming and replacing."),
            ("dbus-broker-launch", "Activation request for 'org.bluez' failed."),
            ("systemd-ssh-generator", "Failed to query local AF_VSOCK CID: Cannot assign requested address"),
            ("(sd-exec-", "/usr/lib/systemd/system-generators/systemd-ssh-generator failed with exit status 1."),
            ("systemd", "sshd-unix-local.socket: Socket unit configuration has changed while unit has been running, no open socket file descriptor left. The socket unit is not functional until restarted."),
            ("udisks2.service", "Error probing device: Error sending ATA command IDENTIFY PACKET DEVICE to '/dev/sr0': Unexpected sense data returned:\n0000: f0 00"),
            ("systemd-udevd.service", "controlC0: Process '/usr/sbin/alsactl -E HOME=/run/alsa -E XDG_RUNTIME_DIR=/run/alsa/runtime restore 0' failed with exit code 99."),
        ] {
            assert!(is(source, 4, text), "{source}: {text}");
        }
        for (source, text) in [
            ("systemd", "Failed to start cups.service - CUPS Scheduler."),
            ("systemd", "foo.service: Failed with result 'exit-code'."),
            ("systemd", "docker.socket: Socket unit configuration has changed while unit has been running, no open socket file descriptor left. The socket unit is not functional until restarted."),
            ("systemd", "Timed out waiting for device dev-disk-by\\x2duuid-1.device - /dev/disk/by-uuid/1."),
            ("systemd-sysctl", "Couldn't write '1' to 'vm/x', ignoring: Permission denied"),
            ("systemd-udevd.service", "sda: Process '/usr/bin/x' failed with exit code 1."),
            ("smartmontools.service", "Device: /dev/sda [SAT], ATA error count increased from 0 to 3"),
            ("systemd-fsck", "/dev/sda2: UNEXPECTED INCONSISTENCY; RUN fsck MANUALLY."),
        ] {
            assert!(!is(source, 3, text), "{source}: {text}");
        }
    }
}
