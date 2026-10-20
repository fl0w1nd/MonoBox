#!/bin/bash
# Experiments 3 + 4: a quarantined ad-hoc binary copied to /Library as a LaunchDaemon, and what the
# "Allow in the Background" toggle (System Settings > General > Login Items & Extensions) does to it.
#
#   sudo ./03-daemon-btm.sh install     build, quarantine, copy, bootstrap; check it runs
#   sudo ./03-daemon-btm.sh observe     state now: heartbeat, processes, launchctl, BTM status
#   sudo ./03-daemon-btm.sh uninstall   bootout and remove everything
#
# Procedure: install → observe → turn the item OFF in Settings → observe → turn it ON → observe →
# reboot → observe → uninstall. Each run appends to target/experiments/daemon-btm-*/.
set -u
. "$(dirname "$0")/lib.sh"

LABEL="$EXP_LABEL_PREFIX.btm"
PLIST="/Library/LaunchDaemons/$LABEL.plist"
INSTALL_DIR="/Library/Application Support/$LABEL"
BIN="$INSTALL_DIR/heartbeat"
WORK=/private/var/tmp/gpuibox-exp-btm
HEARTBEAT="$WORK/heartbeat"

if [ "$(id -u)" != 0 ]; then
	echo "needs sudo" >&2
	exit 2
fi
exp_init "daemon-btm-${1:-}"
trap exp_finish EXIT

# legacy_status: SMAppService.statusForLegacyPlist, queried as the invoking user (as the GUI would).
legacy_status() {
	[ -x "$WORK/legacy-status" ] || return 0
	sudo -u "#${SUDO_UID:-501}" "$WORK/legacy-status" "$PLIST" 2>&1
}

observe() {
	local t now hb_time hb_pid hb_child age
	t=$(now_ms)
	now=$(date +%s)
	if [ -s "$HEARTBEAT" ]; then
		read -r hb_time hb_pid hb_child <"$HEARTBEAT"
		age=$((now - hb_time))
	else
		hb_pid="" hb_child="" age=-1
	fi
	local daemon_alive=no child_alive=no
	[ -n "$hb_pid" ] && alive "$hb_pid" && daemon_alive=yes
	[ -n "$hb_child" ] && alive "$hb_child" && child_alive=yes
	local lc_state disabled
	lc_state=$(launchctl print "system/$LABEL" 2>&1 | sed -n 's/^[[:space:]]*state = //p' | head -1)
	disabled=$(launchctl print-disabled system 2>/dev/null | grep "\"$LABEL\"" | sed 's/^[[:space:]]*//')
	launchctl print "system/$LABEL" >"$EXP_DIR/launchctl-print.txt" 2>&1
	sfltool dumpbtm >"$EXP_DIR/dumpbtm.txt" 2>&1
	grep -n -B3 -A12 "$LABEL" "$EXP_DIR/dumpbtm.txt" >"$EXP_DIR/dumpbtm-excerpt.txt" 2>/dev/null
	local btm_disp
	btm_disp=$(grep -A12 "$LABEL" "$EXP_DIR/dumpbtm.txt" | grep -m1 -i 'Disposition' | sed 's/^[[:space:]]*//')
	local signals
	signals=$(tr '\n' ' ' <"$HEARTBEAT.signals" 2>/dev/null)
	step observe 1 "$t" "signals=[${signals}] heartbeat_age=${age}s daemon_alive=$daemon_alive child_alive=$child_alive launchctl_state=${lc_state:-not-loaded} print_disabled=[${disabled:-none}] legacy_status=$(legacy_status) btm=[${btm_disp:-not listed}]"
}

case "${1:-}" in
install)
	mkdir -p "$WORK"
	t=$(now_ms)
	clang -O2 -o "$WORK/heartbeat" "$(dirname "$0")/heartbeat.c" &&
		codesign -s - -f "$WORK/heartbeat" 2>/dev/null &&
		swiftc -O -o "$WORK/legacy-status" "$(dirname "$0")/legacy-status.swift" 2>"$EXP_DIR/swiftc.log"
	step build $(($? == 0)) "$t" "$(codesign -dv "$WORK/heartbeat" 2>&1 | grep -E 'Signature|flags' | tr '\n' ' ')"

	# Simulate a Safari download: quarantine flag 0081 (not yet user-approved).
	xattr -w com.apple.quarantine "0081;$(printf %x "$(date +%s)");Safari;" "$WORK/heartbeat"
	note "staged: xattr=[$(xattr -p com.apple.quarantine "$WORK/heartbeat" 2>&1)] spctl=[$(spctl -a -vv -t exec "$WORK/heartbeat" 2>&1 | tr '\n' ' ')]"

	t=$(now_ms)
	mkdir -p "$INSTALL_DIR"
	cp "$WORK/heartbeat" "$BIN.tmp" && mv -f "$BIN.tmp" "$BIN"
	chown -R root:wheel "$INSTALL_DIR" && chmod 755 "$INSTALL_DIR" "$BIN"
	q=$(xattr -p com.apple.quarantine "$BIN" 2>/dev/null)
	step copy-keeps-quarantine $([ -n "$q" ] && echo 1 || echo 0) "$t" "quarantine after cp: [${q:-none}]"

	cat >"$PLIST" <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
	<key>Label</key><string>$LABEL</string>
	<key>ProgramArguments</key><array><string>$BIN</string><string>$HEARTBEAT</string></array>
	<key>RunAtLoad</key><true/>
	<key>KeepAlive</key><true/>
	<key>ThrottleInterval</key><integer>2</integer>
</dict></plist>
PL
	chown root:wheel "$PLIST" && chmod 644 "$PLIST"
	note "legacy_status before bootstrap: $(legacy_status)"

	t=$(now_ms)
	rm -f "$HEARTBEAT" "$HEARTBEAT.signals"
	err=$(launchctl bootstrap system "$PLIST" 2>&1)
	if wait_for 8 test -s "$HEARTBEAT"; then
		step quarantined-binary-runs 1 "$t" "launchd ran the quarantined ad-hoc binary"
	else
		step quarantined-binary-runs 0 "$t" "no heartbeat: ${err} $(launchctl print "system/$LABEL" 2>&1 | grep -E 'last exit|state' | tr '\n' ' ')"
		# Retry without quarantine to separate the two causes.
		launchctl bootout "system/$LABEL" >/dev/null 2>&1
		xattr -d com.apple.quarantine "$BIN"
		t=$(now_ms)
		launchctl bootstrap system "$PLIST" 2>&1
		wait_for 8 test -s "$HEARTBEAT"
		step unquarantined-binary-runs $(($? == 0)) "$t" "after xattr -d"
	fi
	observe
	echo
	echo "Now: System Settings > General > Login Items & Extensions, turn OFF the item for $LABEL"
	echo "(it may show as 'heartbeat' or an unidentified developer), then: sudo $0 observe"
	;;
observe)
	observe
	;;
uninstall)
	t=$(now_ms)
	launchctl bootout "system/$LABEL" >/dev/null 2>&1
	rm -f "$PLIST"
	rm -rf "$INSTALL_DIR" "$WORK"
	step uninstall 1 "$t" "removed $PLIST, $INSTALL_DIR, $WORK"
	;;
*)
	echo "usage: sudo $0 install|observe|uninstall" >&2
	exit 2
	;;
esac
