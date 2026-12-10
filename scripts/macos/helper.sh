#!/bin/bash
set -euo pipefail

LABEL=dev.monobox.helper
PLIST=/Library/LaunchDaemons/$LABEL.plist
EXE=monobox-helper
SOCKET=helper.sock
PREFIX="/Library/Application Support/monobox"
BIN="$PREFIX/bin"
STATE="$PREFIX/state"
LOGS=/Library/Logs/monobox
RUN=/var/run/monobox

die() {
	echo "error: $*" >&2
	exit 1
}

need_root() {
	[ "$(id -u)" = 0 ] || die "run with sudo"
}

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

stage_plist() {
	"$BIN/.$EXE.new" launchd-plist "$1" >"$PLIST.new"
	plutil -lint "$PLIST.new" >/dev/null
	chown root:wheel "$PLIST.new"
	chmod 644 "$PLIST.new"
}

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
	[ $# -ge 3 ] || die "usage: sudo $0 install <monobox-helper> <sing-box> [uid]"
	helper=$2 singbox=$3 owner=${4:-${SUDO_UID:-}}
	[[ "$owner" =~ ^[0-9]+$ ]] && [ "$owner" != 0 ] || die "owner uid missing or root; pass it explicitly"
	id -un "$owner" >/dev/null 2>&1 || die "no user with uid $owner"

	install -d -o root -g wheel -m 755 "$PREFIX" "$BIN" "$LOGS"
	trap 'rm -f "$BIN/.$EXE.new" "$BIN/.sing-box.new" "$PLIST.new"' EXIT
	stage "$helper" "$EXE"
	stage "$singbox" sing-box
	stage_plist "$owner"
	"$BIN/.sing-box.new" version >/dev/null || die "$singbox does not run"

	bootout
	install -d -o root -g wheel -m 700 "$STATE"
	publish "$EXE"
	publish sing-box
	mv -f "$PLIST.new" "$PLIST"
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
	if [ -e "$STATE/proxy-port.json" ]; then
		[ -x "$BIN/$EXE" ] || die "system proxy not cleaned up; port record in $STATE, no $BIN/$EXE to clean it up"
		"$BIN/$EXE" clear-system-proxy "$STATE" || die "system proxy not cleaned up; $BIN and $STATE kept"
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
	echo "usage: sudo $0 install <monobox-helper> <sing-box> [uid] | sudo $0 uninstall [--purge] | sudo $0 restart | $0 status" >&2
	exit 2
	;;
esac
