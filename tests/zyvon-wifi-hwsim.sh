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
n=0
for _ in 1 2 3 4 5; do
    "$W" forget 'Kodu võrk: 2.4' >/dev/null; printf 'wrong-password\n' | "$W" join 'Kodu võrk: 2.4' --stdin >/dev/null 2>&1
    printf 'õige-parool "1" \\x\n' | "$W" join 'Kodu võrk: 2.4' --stdin >/dev/null 2>&1 && n=$((n + 1))
done
[ $n = 5 ] && ok "the right password straight after a wrong one, 5 times" || bad "the right password after a wrong one: $n of 5"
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

# NetworkManager arrives later (GNOME and KDE bring it): it gets the saved
# networks and the card, and nothing of ours keeps using it.
DROP=/etc/systemd/system/NetworkManager.service.d/zyvon-wifi.conf
[ -e "$DROP" ] && ok "NetworkManager's service calls the handover" || { bad "no $DROP in this image"; mkdir -p "${DROP%/*}"; }
printf '[Service]\nExecStartPre=-+%s handover\n' "$W" > "$DROP"
ln -sf /dev/null /etc/systemd/system/wpa_supplicant.service      # as in the image, Wi-Fi not chosen
systemctl daemon-reload
command -v nmcli >/dev/null || apt-get -y -qq install network-manager >/dev/null 2>&1
systemctl is-active --quiet NetworkManager || systemctl start NetworkManager
nm_on() { nmcli -t -f DEVICE,STATE,CONNECTION device | grep -qF "$ME:connected:$1"; }
for _ in $(seq 60); do nm_on '' && ip -4 addr show "$ME" | grep -q '10\.9\.' && break; sleep 1; done
nm_on 'WPA3 only' && ok "NetworkManager joined the network in use before, by itself (WPA3)" || bad "NetworkManager: $(nmcli -t -f DEVICE,STATE,CONNECTION device | tr '\n' ' ') $(journalctl -u NetworkManager -n 8 --no-pager -o cat | tail -8)"
ip -4 addr show "$ME" | grep -q '10\.9\.2\.' && ok "with an address" || bad "no address: $(ip -4 -o addr show "$ME")"
{ ! systemctl is-active --quiet "wpa_supplicant@$ME" && ! systemctl is-enabled --quiet "wpa_supplicant@$ME" 2>/dev/null && [ ! -e "/etc/wpa_supplicant/wpa_supplicant-$ME.conf" ] && [ ! -e /etc/systemd/network/20-zyvon-wifi.network ]; } \
    && ok "only NetworkManager uses the card" || bad "ours still there: $(ls /etc/wpa_supplicant /etc/systemd/network | tr '\n' ' ')"
[ "$(stat -c %a /etc/NetworkManager/system-connections/zyvon-*.nmconnection | sort -u)" = 600 ] && ok "only root can read the passwords there" || bad "key file mode"
nmcli -w 40 connection up id 'Kodu võrk: 2.4' > "$D/o" 2>&1; rc=$?
{ [ $rc = 0 ] && ip -4 addr show "$ME" | grep -q '10\.9\.1\.'; } && ok "letters, quotes and backslashes came along" || bad "second network: rc=$rc $(cat "$D/o")"
"$W" status | grep -q '^Connected to Kodu võrk: 2.4 (10\.9\.1\.' && ok "status, through NetworkManager" || bad "status: $("$W" status)"
"$W" list --plain | grep -qF "	wpa	Kodu võrk: 2.4" && ok "list, through NetworkManager" || bad "list: $("$W" list --plain)"
# a new password on the router: the saved one is wrong from now on
nmcli connection modify id 'Kodu võrk: 2.4' wifi-sec.psk not-the-password; nmcli connection up id 'WPA3 only' >/dev/null 2>&1
printf 'wrong-password\n' | "$W" join 'Kodu võrk: 2.4' --stdin > "$D/o" 2>&1 && bad "NetworkManager took a wrong password" || ok "NetworkManager: a wrong password is refused ($(tail -1 "$D/o"))"
[ "$(nmcli -s -g 802-11-wireless-security.psk connection show 'Kodu võrk: 2.4')" = not-the-password ] && ok "and what was saved before is back" || bad "after a failed join: $(nmcli -t -f NAME connection show | tr '\n' ' ')"
printf 'õige-parool "1" \\x\n' | "$W" join 'Kodu võrk: 2.4' --stdin > "$D/o" 2>&1; rc=$?
{ [ $rc = 0 ] && ip -4 addr show "$ME" | grep -q '10\.9\.1\.'; } && ok "join with a new password" || bad "join: rc=$rc $(cat "$D/o"); $(nmcli -t -f NAME connection show | tr '\n' ' ')"
"$W" off >/dev/null; "$W" list 2>&1 | grep -q 'Wi-Fi is off' && ok "off, through NetworkManager" || bad "off: $("$W" list 2>&1)"
"$W" on >/dev/null
# (That switch is for every radio of the machine: here the access points too.)
pkill -x hostapd; sleep 1
for i in 1 2 3 4; do ip netns exec "ap$i" hostapd -B "$D/ap$i.conf" >/dev/null 2>&1; done
for _ in $(seq 60); do "$W" status 2>/dev/null | grep -q '10\.9' && break; sleep 1; done
"$W" status | grep -q '10\.9' && ok "on, through NetworkManager" || bad "on: $("$W" status)"
"$W" forget 'Kodu võrk: 2.4' >/dev/null && ! nmcli -t -f NAME connection show | grep -q '^Kodu' && ok "forget, through NetworkManager" || bad "forget: $(nmcli -t -f NAME connection show | tr '\n' ' ')"

[ "$fails" -eq 0 ] && echo "all Wi-Fi checks passed" || { echo "$fails FAILED"; exit 1; }
