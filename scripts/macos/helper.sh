#!/bin/bash
# Installs GPUI-Box Helper (helperd, the privileged lifecycle daemon) as a root LaunchDaemon
# (docs/research/macos-lifecycle.md §6).
#
#   sudo scripts/macos/helper.sh install <gpui-box-helper> <sing-box> [owner-uid]
#   sudo scripts/macos/helper.sh uninstall [--purge]
#   scripts/macos/helper.sh status
#
# The owner defaults to the user running sudo; only that user (and root) may use the socket.
# install replaces a running helper: bootout sends SIGTERM, the helper restores the system proxy
# and stops the core, launchd waits up to ExitTimeOut. The running intent survives, so the core
# comes back after bootstrap. It also removes the helper's earlier name (dev.gpuibox.helperd),
# whose state it shares. --purge also deletes state (last good profile, journal) and logs.
set -euo pipefail

LABEL=dev.gpuibox.helper
PLIST=/Library/LaunchDaemons/$LABEL.plist
EXE=gpui-box-helper
SOCKET=helper.sock
# Before the rename: same state directory, other label, binary and socket.
OLD_LABEL=dev.gpuibox.helperd
PREFIX="/Library/Application Support/gpui-box"
BIN="$PREFIX/bin"
STATE="$PREFIX/state"
LOGS=/Library/Logs/gpui-box
RUN=/var/run/gpui-box

die() {
	echo "error: $*" >&2
	exit 1
}

need_root() {
	[ "$(id -u)" = 0 ] || die "run with sudo"
}

# Copies $1 to $BIN/$2 atomically, root-owned, without quarantine (a quarantined ad-hoc binary
# hangs behind a Gatekeeper dialog under launchd, docs/research/macos-experiments.md §4).
place() {
	local src=$1 name=$2
	[ -x "$src" ] || die "$src is not an executable"
	cp "$src" "$BIN/.$name.new"
	chown root:wheel "$BIN/.$name.new"
	chmod 755 "$BIN/.$name.new"
	xattr -d com.apple.quarantine "$BIN/.$name.new" 2>/dev/null || true
	if xattr -p com.apple.quarantine "$BIN/.$name.new" >/dev/null 2>&1; then
		die "could not clear quarantine on $name"
	fi
	mv -f "$BIN/.$name.new" "$BIN/$name"
}

write_plist() {
	local owner=$1 tmp=$PLIST.new
	cat >"$tmp" <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>$LABEL</string>
	<key>ProgramArguments</key>
	<array>
		<string>$BIN/$EXE</string>
		<string>--owner-uid</string>
		<string>$owner</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<true/>
	<key>ThrottleInterval</key>
	<integer>5</integer>
	<!-- SIGTERM → core stop (up to 12 s, then SIGKILL) and proxy restore must fit. -->
	<key>ExitTimeOut</key>
	<integer>25</integer>
	<!-- The core carries interactive traffic; keep it out of background QoS. -->
	<key>ProcessType</key>
	<string>Interactive</string>
	<key>Umask</key>
	<integer>18</integer>
	<!-- Output before the helper's own log is set up (bad arguments, early panics). -->
	<key>StandardErrorPath</key>
	<string>$LOGS/helper.stderr.log</string>
</dict>
</plist>
PL
	plutil -lint "$tmp" >/dev/null
	chown root:wheel "$tmp"
	chmod 644 "$tmp"
	mv -f "$tmp" "$PLIST"
}

# Unloads the job $1 (default $LABEL), waiting for it to stop the core and restore the proxy.
bootout() {
	local label=${1:-$LABEL}
	if launchctl print "system/$label" >/dev/null 2>&1; then
		launchctl bootout "system/$label" || true
		for _ in $(seq 1 60); do
			launchctl print "system/$label" >/dev/null 2>&1 || return 0
			sleep 0.5
		done
		die "$label did not unload"
	fi
}

# Removes the helper installed under its earlier name; its state stays for the new one.
remove_old() {
	bootout "$OLD_LABEL"
	rm -f "/Library/LaunchDaemons/$OLD_LABEL.plist" "$BIN/helperd" "$RUN/helperd.sock" "$LOGS/helperd.stderr.log"
}

case "${1:-}" in
install)
	need_root
	[ $# -ge 3 ] || die "usage: sudo $0 install <gpui-box-helper> <sing-box> [owner-uid]"
	helper=$2 singbox=$3 owner=${4:-${SUDO_UID:-}}
	[[ "$owner" =~ ^[0-9]+$ ]] && [ "$owner" != 0 ] || die "owner uid missing or root; pass it explicitly"
	id -un "$owner" >/dev/null 2>&1 || die "no user with uid $owner"
	"$singbox" version >/dev/null || die "$singbox does not run"

	bootout
	remove_old
	install -d -o root -g wheel -m 755 "$PREFIX" "$BIN" "$LOGS"
	install -d -o root -g wheel -m 700 "$STATE"
	place "$helper" "$EXE"
	place "$singbox" sing-box
	write_plist "$owner"
	launchctl enable "system/$LABEL"
	launchctl bootstrap system "$PLIST"
	"$BIN/$EXE" ping "$RUN/$SOCKET"
	echo "installed $LABEL for $(id -un "$owner") (uid $owner)"
	;;
uninstall)
	need_root
	bootout
	remove_old
	rm -f "$PLIST"
	rm -rf "$BIN" "$RUN"
	if [ "${2:-}" = --purge ]; then
		rm -rf "$PREFIX" "$LOGS"
		echo "uninstalled $LABEL, state and logs removed"
	else
		echo "uninstalled $LABEL; state kept in $STATE, logs in $LOGS"
	fi
	;;
status)
	if launchctl print "system/$LABEL" >/dev/null 2>&1; then
		launchctl print "system/$LABEL" | grep -E '^\s*(state|pid|last exit code|runs) =' | sed 's/^[[:space:]]*/  /'
		"$BIN/$EXE" ping "$RUN/$SOCKET" || true
	else
		echo "$LABEL is not loaded"
	fi
	;;
*)
	echo "usage: sudo $0 install <gpui-box-helper> <sing-box> [owner-uid] | sudo $0 uninstall [--purge] | $0 status" >&2
	exit 2
	;;
esac
