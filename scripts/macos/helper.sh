#!/bin/bash
# Installs GPUI-Box Helper (helperd, the privileged lifecycle daemon) as a root LaunchDaemon.
#
#   sudo scripts/macos/helper.sh install <gpui-box-helper> <sing-box> [uid]
#   sudo scripts/macos/helper.sh uninstall [--purge]
#   sudo scripts/macos/helper.sh restart
#   scripts/macos/helper.sh status
#
# The owner defaults to the user running sudo; only that user (and root) may use the socket.
# install replaces a running helper: bootout sends SIGTERM, the helper restores the system proxy
# and the system DNS (and flushes the DNS caches) and stops the core, launchd waits up to
# ExitTimeOut. The switches survive; the core starts again once the GUI reconnects and sends
# its config.
# uninstall restores what the journals still record (`gpui-box-helper restore-system-proxy`) before removing
# the binaries; while a journal is left, it keeps the state directory, --purge or not, and fails.
# --purge also deletes state (switches, journals) and logs.
set -euo pipefail

LABEL=dev.gpuibox.helper
PLIST=/Library/LaunchDaemons/$LABEL.plist
EXE=gpui-box-helper
SOCKET=helper.sock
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

# Copies $1 to $BIN/.$2.new, root-owned, without quarantine (a quarantined ad-hoc binary hangs
# behind a Gatekeeper dialog under launchd). `publish` moves it to $BIN/$2.
stage() {
	local src=$1 name=$2
	[ -x "$src" ] || die "$src is not an executable"
	cp "$src" "$BIN/.$name.new"
	chown root:wheel "$BIN/.$name.new"
	chmod 755 "$BIN/.$name.new"
	xattr -d com.apple.quarantine "$BIN/.$name.new" 2>/dev/null || true
	if xattr -p com.apple.quarantine "$BIN/.$name.new" >/dev/null 2>&1; then
		die "could not clear quarantine on $name"
	fi
}

publish() {
	mv -f "$BIN/.$1.new" "$BIN/$1"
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
		<string>--uid</string>
		<string>$owner</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
	<key>KeepAlive</key>
	<true/>
	<key>ThrottleInterval</key>
	<integer>5</integer>
	<!-- SIGTERM → core stop (up to 12 s, then SIGKILL), then the system proxy and DNS restores and the DNS cache flush (up to 2 s per command), must fit. -->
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

# Unloads the helper, waiting for it to stop the core and restore the proxy and DNS.
bootout() {
	if launchctl print "system/$LABEL" >/dev/null 2>&1; then
		launchctl bootout "system/$LABEL" || true
		for _ in $(seq 1 60); do
			launchctl print "system/$LABEL" >/dev/null 2>&1 || return 0
			sleep 0.5
		done
		die "$LABEL did not unload"
	fi
}

case "${1:-}" in
install)
	need_root
	[ $# -ge 3 ] || die "usage: sudo $0 install <gpui-box-helper> <sing-box> [uid]"
	helper=$2 singbox=$3 owner=${4:-${SUDO_UID:-}}
	[[ "$owner" =~ ^[0-9]+$ ]] && [ "$owner" != 0 ] || die "owner uid missing or root; pass it explicitly"
	id -un "$owner" >/dev/null 2>&1 || die "no user with uid $owner"

	# The installed helper keeps running until both binaries are staged and the staged core runs.
	install -d -o root -g wheel -m 755 "$PREFIX" "$BIN" "$LOGS"
	trap 'rm -f "$BIN/.$EXE.new" "$BIN/.sing-box.new"' EXIT
	stage "$helper" "$EXE"
	stage "$singbox" sing-box
	"$BIN/.sing-box.new" version >/dev/null || die "$singbox does not run"

	bootout
	install -d -o root -g wheel -m 700 "$STATE"
	publish "$EXE"
	publish sing-box
	write_plist "$owner"
	launchctl enable "system/$LABEL"
	launchctl bootstrap system "$PLIST"
	"$BIN/$EXE" ping "$RUN/$SOCKET"
	echo "installed $LABEL for $(id -un "$owner") (uid $owner)"
	;;
restart)
	need_root
	[ $# -eq 1 ] || die "usage: sudo $0 restart"
	launchctl kickstart -k "system/$LABEL"
	"$BIN/$EXE" ping "$RUN/$SOCKET"
	echo "restarted $LABEL"
	;;
uninstall)
	need_root
	bootout
	if [ -e "$STATE/proxy-journal.json" ]; then
		[ -x "$BIN/$EXE" ] || die "settings not restored; journals in $STATE, no $BIN/$EXE to restore them"
		"$BIN/$EXE" restore-system-proxy "$STATE" || die "settings not restored; $BIN and $STATE kept"
	fi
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
	echo "usage: sudo $0 install <gpui-box-helper> <sing-box> [uid] | sudo $0 uninstall [--purge] | sudo $0 restart | $0 status" >&2
	exit 2
	;;
esac
