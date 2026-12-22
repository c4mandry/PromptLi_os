#!/bin/bash
# zyvon-wifi against real access points on simulated radios
# (mac80211_hwsim). Run as root in a throw-away VM with internet:
#   bash tests/zyvon-wifi-hwsim.sh [path/to/zyvon-wifi]
# It installs hostapd and dnsmasq-base there and changes the VM's network.
set -u
W="${1:-/usr/local/bin/zyvon-wifi}"
[ "$(id -u)" = 0 ] || { echo "needs root, in a VM"; exit 2; }
systemd-detect-virt -q || { echo "only in a virtual machine"; exit 2; }
fails=0
ok()  { echo "ok   $1"; }
bad() { echo "FAIL $1"; fails=$((fails + 1)); }
export DEBIAN_FRONTEND=noninteractive
command -v hostapd >/dev/null && command -v dnsmasq >/dev/null || { apt-get -qq update; apt-get -y -qq install hostapd dnsmasq-base >/dev/null 2>&1; }
systemctl disable --now hostapd >/dev/null 2>&1

modprobe mac80211_hwsim radios=5 || { echo "no mac80211_hwsim in this kernel"; exit 2; }
sleep 2
mapfile -t IFS_ < <(for i in /sys/class/net/*; do [ -e "$i/phy80211" ] && basename "$i"; done | sort -V)
ME=${IFS_[0]}
echo "cards: ${IFS_[*]}; this computer uses $ME"
D=$(mktemp -d)
ap() {   # <number> <ssid> <hostapd lines>
    local i=${IFS_[$1]} n=ap$1 phy; phy=$(basename "$(readlink -f "/sys/class/net/$i/phy80211")")
    ip netns add "$n"; iw phy "$phy" set netns name "$n"
    printf 'interface=%s\nssid2=%s\nhw_mode=g\nchannel=%s\n%s\n' "$i" "$(printf '%s' "$2" | od -An -v -t x1 | tr -d ' \n')" "$((1 + $1))" "$3" > "$D/$n.conf"
    ip netns exec "$n" ip link set lo up; ip netns exec "$n" ip addr add "10.9.$1.1/24" dev "$i"
    ip netns exec "$n" hostapd -B "$D/$n.conf" > "$D/$n.log" 2>&1 || { echo "hostapd $2:"; tail -3 "$D/$n.log"; }
    ip netns exec "$n" dnsmasq --interface="$i" --bind-interfaces --port=0 --dhcp-range="10.9.$1.50,10.9.$1.90,1h" --pid-file="$D/$n.pid" --dhcp-leasefile="$D/$n.leases"
}
WPA2='wpa=2
wpa_key_mgmt=WPA-PSK
rsn_pairwise=CCMP
wpa_passphrase=õige-parool "1" \x'
ap 1 'Kodu võrk: 2.4' "$WPA2"
ap 2 'WPA3 only' 'wpa=2
wpa_key_mgmt=SAE
rsn_pairwise=CCMP
ieee80211w=2
sae_password=wpa3-secret'
ap 3 'Cafe free' ''
ap 4 'Company' 'wpa=2
wpa_key_mgmt=WPA-EAP
rsn_pairwise=CCMP
ieee8021x=1
eap_server=1
eap_user_file=/dev/null'
sleep 3

l=$("$W" list --plain); printf '%s\n' "$l" | sed 's/^/     /'
printf '%s\n' "$l" | grep -qF "	wpa	Kodu võrk: 2.4" && ok "a protected network is listed, with its letters" || bad "list: WPA2"
printf '%s\n' "$l" | grep -qP '^\d+\twpa\tWPA3 only$' && ok "a WPA3 network" || bad "list: WPA3"
printf '%s\n' "$l" | grep -qP '^\d+\topen\tCafe free$' && ok "an open one" || bad "list: open"
printf '%s\n' "$l" | grep -qP '^\d+\tenterprise\tCompany$' && ok "a company login is marked" || bad "list: enterprise"

printf 'wrong-password\n' | "$W" join 'Kodu võrk: 2.4' --stdin > "$D/o" 2>&1; rc=$?
{ [ $rc -ne 0 ] && ! ls /etc/wpa_supplicant/wpa_supplicant-*.conf >/dev/null 2>&1; } && ok "a wrong password is refused and not kept ($(tail -1 "$D/o"))" || bad "wrong password: rc=$rc $(cat "$D/o")"
printf 'short\n' | "$W" join 'Kodu võrk: 2.4' --stdin > "$D/o" 2>&1 && bad "a short password was tried" || ok "a password that is too short is refused at once"
printf 'õige-parool "1" \\x\n' | "$W" join 'Kodu võrk: 2.4' --stdin > "$D/o" 2>&1; rc=$?
{ [ $rc = 0 ] && ip -4 addr show "$ME" | grep -q '10\.9\.1\.'; } && ok "WPA2, letters and quotes in name and password ($(tail -1 "$D/o"))" || bad "WPA2: rc=$rc $(cat "$D/o"); $(journalctl -u "wpa_supplicant@$ME" -n 5 --no-pager -o cat | tail -5)"
"$W" status | grep -q 'Kodu võrk: 2.4 (10\.9\.1\.' && ok "status shows name and address" || bad "status: $("$W" status)"
[ "$(stat -c %a "/etc/wpa_supplicant/wpa_supplicant-$ME.conf")" = 600 ] && ok "only root can read the password" || bad "file mode"
systemctl is-enabled --quiet "wpa_supplicant@$ME" && ok "joined again at the next start" || bad "not enabled"

printf 'wpa3-secret\n' | "$W" join 'WPA3 only' --stdin > "$D/o" 2>&1; rc=$?
{ [ $rc = 0 ] && ip -4 addr show "$ME" | grep -q '10\.9\.2\.'; } && ok "WPA3 ($(tail -1 "$D/o"))" || bad "WPA3: rc=$rc $(cat "$D/o"); $(journalctl -u "wpa_supplicant@$ME" -n 5 --no-pager -o cat | tail -5)"
[ "$(grep -c '^network=' "/etc/wpa_supplicant/wpa_supplicant-$ME.conf")" = 2 ] && ok "both networks are remembered" || bad "remembered: $(grep -c '^network=' "/etc/wpa_supplicant/wpa_supplicant-$ME.conf")"
"$W" join 'Cafe free' --stdin < /dev/null > "$D/o" 2>&1; rc=$?
{ [ $rc = 0 ] && ip -4 addr show "$ME" | grep -q '10\.9\.3\.'; } && ok "an open network" || bad "open: rc=$rc $(cat "$D/o")"
"$W" forget 'Cafe free' && [ "$(grep -c '^network=' "/etc/wpa_supplicant/wpa_supplicant-$ME.conf")" = 2 ] && ok "forget removes one" || bad "forget"
R="$D/root"; mkdir -p "$R/etc"; "$W" copy "$R"
{ [ -s "$R/etc/wpa_supplicant/wpa_supplicant-$ME.conf" ] && [ -L "$R/etc/systemd/system/multi-user.target.wants/wpa_supplicant@$ME.service" ] && [ -s "$R/etc/systemd/network/20-zyvon-wifi.network" ]; } \
    && ok "copy for the installed system" || bad "copy"
"$W" off >/dev/null; sleep 1; "$W" status >/dev/null && bad "still connected after off" || ok "off"
"$W" on >/dev/null; for _ in $(seq 20); do "$W" status 2>/dev/null | grep -q '10\.9' && break; sleep 1; done
"$W" status | grep -q '10\.9' && ok "on joins a saved network by itself" || bad "on: $("$W" status)"

[ "$fails" -eq 0 ] && echo "all Wi-Fi checks passed" || { echo "$fails FAILED"; exit 1; }
