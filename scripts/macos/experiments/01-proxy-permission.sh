#!/bin/bash
# Experiment 1: who can change the system proxy, and does "turn it off" restore the original?
#
#   ./01-proxy-permission.sh                    as yourself: no-op writes via networksetup and SCPreferences
#   sudo ./01-proxy-permission.sh               same, as root
#   sudo ./01-proxy-permission.sh --roundtrip   also enable then disable an HTTP proxy on the target
#                                               service, diff the raw dictionary, then restore it exactly
#
# The target is a service whose proxy keys already exist and are disabled (Thunderbolt Bridge
# preferred), so no-op writes change nothing and the round trip never touches the primary service.
# Output: target/experiments/proxy-permission-*/ (steps.jsonl, raw snapshots).
set -u
. "$(dirname "$0")/lib.sh"
exp_init proxy-permission
trap exp_finish EXIT

NETWORKSETUP=/usr/sbin/networksetup
PREFS=/Library/Preferences/SystemConfiguration/preferences.plist

# snapshot <file>: {serviceID: {"name", "proxies"}} for every service, straight from the plist.
snapshot() {
	python3 - "$PREFS" "$1" <<'PY'
import json, plistlib, sys
d = plistlib.load(open(sys.argv[1], "rb"))
out = {k: {"name": v.get("UserDefinedName"), "proxies": v.get("Proxies")} for k, v in d["NetworkServices"].items()}
json.dump(out, open(sys.argv[2], "w"), indent=1, sort_keys=True, default=str)
PY
}

# proxies_of <snapshot> <serviceID>: canonical JSON of one service's Proxies.
proxies_of() {
	python3 -c 'import json, sys; print(json.dumps(json.load(open(sys.argv[1]))[sys.argv[2]]["proxies"], sort_keys=True))' "$1" "$2"
}

t=$(now_ms)
snapshot "$EXP_DIR/before.json"
step snapshot 1 "$t" "$EXP_DIR/before.json"

# Leftovers from other clients: proxy host present but disabled. Evidence for "writing off is not restoring".
note "$(python3 - "$EXP_DIR/before.json" <<'PY'
import json, sys
s = json.load(open(sys.argv[1]))
left = [f'{v["name"]}: {p.get("HTTPProxy")}:{p.get("HTTPPort")}' for v in s.values() if (p := v["proxies"]) and p.get("HTTPProxy") and not p.get("HTTPEnable")]
print("disabled-but-set HTTP proxies (left by earlier clients): " + ("; ".join(left) or "none"))
PY
)"

read -r SID SNAME <<<"$(python3 - "$EXP_DIR/before.json" <<'PY'
import json, sys
s = json.load(open(sys.argv[1]))
ok = [(k, v["name"]) for k, v in s.items() if (p := v["proxies"]) and p.get("HTTPEnable") == 0 and p.get("SOCKSEnable") == 0 and not p.get("__INACTIVE__")]
ok.sort(key=lambda kv: kv[1] != "Thunderbolt Bridge")
print(*(ok[0] if ok else ("", "")))
PY
)"
# Service names may contain spaces; the ID is the first word.
SNAME=$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]]["name"])' "$EXP_DIR/before.json" "$SID" 2>/dev/null)
if [ -z "$SID" ]; then
	step pick-target 0 "$(now_ms)" "no service with existing, disabled HTTP/SOCKS keys"
	exit 1
fi
step pick-target 1 "$(now_ms)" "$SNAME ($SID)"

# networksetup no-op: the HTTP proxy is already off on the target.
t=$(now_ms)
out=$("$NETWORKSETUP" -setwebproxystate "$SNAME" off 2>&1)
rc=$?
[ $rc = 0 ] && ok=1 || ok=0
step networksetup-noop "$ok" "$t" "exit=$rc ${out}"

# SCPreferences no-op: lock, write the same dictionary back, commit, apply.
t=$(now_ms)
if [ ! -x "$EXP_DIR/scprefs" ]; then
	swiftc -O -o "$EXP_DIR/scprefs" "$(dirname "$0")/scprefs.swift" 2>"$EXP_DIR/swiftc.log"
fi
out=$("$EXP_DIR/scprefs" noop "$SID" 2>&1)
rc=$?
[ $rc = 0 ] && ok=1 || ok=0
step scprefs-noop "$ok" "$t" "exit=$rc ${out}"

t=$(now_ms)
snapshot "$EXP_DIR/after-noop.json"
if [ "$(proxies_of "$EXP_DIR/before.json" "$SID")" = "$(proxies_of "$EXP_DIR/after-noop.json" "$SID")" ]; then
	step noop-unchanged 1 "$t" "raw Proxies identical"
else
	step noop-unchanged 0 "$t" "before=$(proxies_of "$EXP_DIR/before.json" "$SID") after=$(proxies_of "$EXP_DIR/after-noop.json" "$SID")"
fi

# Real write: a no-op may be short-circuited, so flip the (empty-host) HTTP state on and back off.
# The target is never the primary service, so traffic is unaffected; the final dictionary is identical.
t=$(now_ms)
out=$("$NETWORKSETUP" -setwebproxystate "$SNAME" on 2>&1)
rc=$?
snapshot "$EXP_DIR/after-on.json"
enabled=$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))[sys.argv[2]]["proxies"].get("HTTPEnable"))' "$EXP_DIR/after-on.json" "$SID")
"$NETWORKSETUP" -setwebproxystate "$SNAME" off >/dev/null 2>&1
snapshot "$EXP_DIR/after-on-off.json"
same=$([ "$(proxies_of "$EXP_DIR/before.json" "$SID")" = "$(proxies_of "$EXP_DIR/after-on-off.json" "$SID")" ] && echo yes || echo no)
[ $rc = 0 ] && [ "$enabled" = 1 ] && ok=1 || ok=0
step networksetup-real-write "$ok" "$t" "exit=$rc HTTPEnable-after-on=$enabled identical-after-off=$same ${out}"
note "authorization right system.services.systemconfiguration.network: $(security authorizationdb read system.services.systemconfiguration.network 2>/dev/null | plutil -extract rule json -o - - 2>/dev/null)"

[ "${1:-}" = "--roundtrip" ] || exit 0
if [ "$(id -u)" != 0 ]; then
	step roundtrip 0 "$(now_ms)" "--roundtrip needs sudo"
	exit 1
fi

# Round trip the way sing-box's darwin code does it: set host/port, then write "off".
t=$(now_ms)
"$NETWORKSETUP" -setwebproxy "$SNAME" 127.0.0.1 18080 &&
	"$NETWORKSETUP" -setsocksfirewallproxy "$SNAME" 127.0.0.1 18080 &&
	"$NETWORKSETUP" -setwebproxystate "$SNAME" off &&
	"$NETWORKSETUP" -setsocksfirewallproxystate "$SNAME" off
rc=$?
snapshot "$EXP_DIR/after-off.json"
before=$(proxies_of "$EXP_DIR/before.json" "$SID")
after=$(proxies_of "$EXP_DIR/after-off.json" "$SID")
if [ "$before" = "$after" ]; then
	step networksetup-off-restores 1 "$t" "exit=$rc; raw Proxies identical after on/off"
else
	step networksetup-off-restores 0 "$t" "exit=$rc; before=$before after=$after"
fi

# Exact restore through SCPreferences, the journal approach.
t=$(now_ms)
python3 -c 'import json, sys; json.dump(json.load(open(sys.argv[1]))[sys.argv[2]]["proxies"], open(sys.argv[3], "w"))' \
	"$EXP_DIR/before.json" "$SID" "$EXP_DIR/original-proxies.json"
out=$("$EXP_DIR/scprefs" set "$SID" "$EXP_DIR/original-proxies.json" 2>&1)
rc=$?
snapshot "$EXP_DIR/after-restore.json"
restored=$(proxies_of "$EXP_DIR/after-restore.json" "$SID")
if [ $rc = 0 ] && [ "$before" = "$restored" ]; then
	step scprefs-exact-restore 1 "$t" "raw Proxies identical to the original"
else
	step scprefs-exact-restore 0 "$t" "exit=$rc ${out}; before=$before restored=$restored"
fi
