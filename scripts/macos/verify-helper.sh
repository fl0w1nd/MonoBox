#!/bin/bash
# Installs helperd and checks it on the real system. Run as yourself; it asks for sudo once.
#
#   scripts/macos/verify-helper.sh
#
# Steps: build → install → start a core → the GUI lease turns the system proxy on → the lease
# holder is SIGKILLed → proxy restored → helperd is SIGKILLed while the proxy is on → launchd
# restarts it, the startup recovery restores the proxy and the core resumes → SIGTERM with the
# proxy on → restored → root round trip of the SCPreferences store. Every service's Proxies
# dictionary must end up byte-identical to the snapshot taken at the start.
# The test profile only has a direct outbound, so traffic keeps flowing while the proxy is on.
# helperd stays installed with the core stopped; remove it with scripts/macos/helper.sh uninstall.
set -u
. "$(dirname "$0")/experiments/lib.sh"
cd "$EXP_ROOT"

LABEL=dev.gpuibox.helper
[ "$(id -u)" != 0 ] || { echo "run as yourself, not with sudo" >&2; exit 2; }
exp_init helperd-verify
CTL=target/release/examples/ctl
SB=.cache/bin/sing-box
PREFS=/Library/Preferences/SystemConfiguration/preferences.plist

# All services' Proxies dictionaries, canonical JSON.
snapshot() {
	python3 -I -c 'import json, plistlib, sys
p = plistlib.load(open(sys.argv[1], "rb"))
print(json.dumps({k: v.get("Proxies") for k, v in p["NetworkServices"].items()}, sort_keys=True, default=repr))' "$PREFS"
}

proxy_port() { scutil --proxy | sed -n 's/^ *HTTPPort : //p'; }
proxy_is() { [ "$(proxy_port)" = "$1" ]; }
proxy_restored() { [ "$(snapshot)" = "$BEFORE" ]; }
helperd_pid() { launchctl print "system/$LABEL" 2>/dev/null | sed -n 's/^[[:space:]]*pid = //p'; }
core_pid() { $CTL status 2>/dev/null | sed -n 's/^Started .* pid=\([0-9]*\) .*/\1/p'; }

start_hold() {
	$CTL hold-proxy >>"$EXP_DIR/hold.log" 2>&1 &
	HOLD=$!
}

t=$(now_ms)
cargo build -q --release -p helperd -p helper-api --examples 2>"$EXP_DIR/build.log" &&
	TEST_BIN=$(cargo test -p helperd --test macos_proxy_store --no-run 2>&1 | sed -n 's/.*(\(target\/[^)]*\)).*/\1/p' | tail -1)
step build $([ -n "${TEST_BIN:-}" ] && echo 1 || echo 0) "$t" "test binary: ${TEST_BIN:-?}"

BEFORE=$(snapshot)
echo "$BEFORE" >"$EXP_DIR/proxies-before.json"
note "system proxy before: $(scutil --proxy | tr -s ' \n' ' ')"

t=$(now_ms)
sudo scripts/macos/helper.sh install target/release/gpui-box-helper "$SB" "$(id -u)" >"$EXP_DIR/install.log" 2>&1
ok=$?
step install $((ok == 0)) "$t" "$(tr '\n' ' ' <"$EXP_DIR/install.log") quarantine=[$(xattr -p com.apple.quarantine "/Library/Application Support/gpui-box/bin/gpui-box-helper" 2>&1)]"
[ $ok = 0 ] || exit 1

PORT=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
cat >"$EXP_DIR/profile.json" <<EOF
{
  "log": {"level": "info"},
  "inbounds": [{"type": "mixed", "tag": "mixed-in", "listen": "127.0.0.1", "listen_port": $PORT}],
  "outbounds": [{"type": "direct", "tag": "direct"}]
}
EOF
t=$(now_ms)
out=$($CTL start "$EXP_DIR/profile.json" 2>&1)
step core-start $([[ "$out" == Started* ]] && echo 1 || echo 0) "$t" "$out"

t=$(now_ms)
start_hold
wait_for 10 proxy_is "$PORT"
ok=$?
code=$(curl -s -o /dev/null -w '%{http_code}' -m 10 -x "http://127.0.0.1:$PORT" http://captive.apple.com/)
step proxy-on-with-lease $((ok == 0)) "$t" "scutil HTTPPort=$(proxy_port) curl via core=$code $(tail -1 "$EXP_DIR/hold.log")"

t=$(now_ms)
kill -9 $HOLD
wait $HOLD 2>/dev/null
wait_for 10 proxy_restored
step gui-killed-restores $(($? == 0)) "$t" "scutil HTTPPort=$(proxy_port)"

start_hold
wait_for 10 proxy_is "$PORT"
old_helperd=$(helperd_pid) old_core=$(core_pid)
t=$(now_ms)
sudo kill -9 "$old_helperd"
wait $HOLD 2>/dev/null
wait_for 20 proxy_restored
restored=$?
wait_for 20 sh -c "[ -n \"\$($CTL status 2>/dev/null | grep '^Started')\" ]"
new_helperd=$(helperd_pid) new_core=$(core_pid)
ok=0
[ $restored = 0 ] && [ -n "$new_core" ] && [ "$new_helperd" != "$old_helperd" ] && ! alive "$old_core" && ok=1
step helperd-killed-recovers $ok "$t" "helperd ${old_helperd}->${new_helperd} core ${old_core}->${new_core} old_core_alive=$(alive "$old_core" && echo yes || echo no) restored=$((restored == 0))"

start_hold
wait_for 10 proxy_is "$PORT"
old_helperd=$(helperd_pid)
t=$(now_ms)
sudo launchctl kill SIGTERM "system/$LABEL"
wait $HOLD 2>/dev/null
wait_for 20 proxy_restored
restored=$?
log=$(sudo grep -h -E "core going down|system proxy restored|shutting down|bye" /Library/Logs/gpui-box/helper.*log | tail -4 | tr '\n' ' ')
step sigterm-restores $((restored == 0)) "$t" "pid $old_helperd log: $log"

wait_for 20 sh -c "[ -n \"\$($CTL status 2>/dev/null | grep '^Started')\" ]"
t=$(now_ms)
out=$($CTL stop 2>&1)
step core-stop $([[ "$out" == Stopped* ]] && echo 1 || echo 0) "$t" "$out"

t=$(now_ms)
sudo "$TEST_BIN" --ignored --test-threads 1 >"$EXP_DIR/root-roundtrip.log" 2>&1
step scpreferences-root-roundtrip $(($? == 0)) "$t" "$(grep -E '^test |test result' "$EXP_DIR/root-roundtrip.log" | tr '\n' ' ')"

AFTER=$(snapshot)
echo "$AFTER" >"$EXP_DIR/proxies-after.json"
t=$(now_ms)
step proxies-identical $([ "$AFTER" = "$BEFORE" ] && echo 1 || echo 0) "$t" "$(diff <(echo "$BEFORE" | python3 -m json.tool) <(echo "$AFTER" | python3 -m json.tool) | head -20 | tr '\n' ' ')"
sudo cp /Library/Logs/gpui-box/helper.*log "$EXP_DIR/" 2>/dev/null
sudo chown "$(id -u)" "$EXP_DIR"/helper.*log 2>/dev/null
echo "log: $EXP_LOG"
