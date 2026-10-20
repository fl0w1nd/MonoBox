#!/bin/bash
# Experiment 5: does launchd clean up a supervisor's child (sing-box) when the supervisor dies?
#
#   ./02-launchd-pgroup.sh        user LaunchAgent (gui/<uid> domain), no sudo
#   sudo ./02-launchd-pgroup.sh   LaunchDaemon (system domain), the real helperd setup
#
# A fake helperd (bash) spawns a child (sleep) in its process group, the way std::process::Command
# does, records the PIDs, and waits. Each case then ends the parent in a different way and checks
# whether the child survived. Work files live in /private/var/tmp (outside TCC-protected folders,
# which a root daemon cannot read); results go to target/experiments/launchd-pgroup-*/.
set -u
. "$(dirname "$0")/lib.sh"
exp_init launchd-pgroup

if [ "$(id -u)" = 0 ]; then
	DOMAIN=system
else
	DOMAIN=gui/$(id -u)
fi
WORK=/private/var/tmp/gpuibox-exp-pgroup-$(id -u)
rm -rf "$WORK"
mkdir -p "$WORK"

# parent.sh <state-file> <plain|setsid> <exit-after-seconds, 0 = wait forever>
cat >"$WORK/parent.sh" <<'SH'
#!/bin/bash
if [ "$2" = setsid ]; then
	/usr/bin/perl -MPOSIX -e 'POSIX::setsid(); exec "/bin/sleep", "100000"' &
else
	/bin/sleep 100000 &
fi
child=$!
sleep 0.3
echo "parent=$$ child=$child parent_pgid=$(ps -o pgid= -p $$ | tr -d ' ') child_pgid=$(ps -o pgid= -p $child | tr -d ' ') parent_sid=$(ps -o sess= -p $$ | tr -d ' ')" >>"$1"
if [ "$3" != 0 ]; then
	sleep "$3"
	exit 0
fi
wait
SH
chmod 755 "$WORK/parent.sh"

LABELS=""
cleanup() {
	for label in $LABELS; do
		launchctl bootout "$DOMAIN/$label" >/dev/null 2>&1
	done
	# Children that outlived their parent in a case below.
	for pid in $(cat "$WORK"/*.state 2>/dev/null | sed -n 's/.*child=\([0-9]*\).*/\1/p'); do
		alive "$pid" && kill -9 "$pid" 2>/dev/null
	done
	cp "$WORK"/*.state "$WORK"/*.plist "$EXP_DIR"/ 2>/dev/null
	exp_finish
}
trap cleanup EXIT

field() { sed -n "s/.*$2=\([0-9]*\).*/\1/p" "$1" | tail -1; }

# run_case <name> <plain|setsid> <keepalive true|false> <abandon true|false> <exit-after> <end: kill9|bootout|self> <expect child: dies|survives>
# The contrast cases (AbandonProcessGroup, a child that calls setsid) expect the orphan to survive.
run_case() {
	local name=$1 childmode=$2 keepalive=$3 abandon=$4 exit_after=$5 ending=$6 expect=$7
	local label="$EXP_LABEL_PREFIX.pg-$name" state="$WORK/$name.state" plist="$WORK/$name.plist"
	LABELS="$LABELS $label"
	cat >"$plist" <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
	<key>Label</key><string>$label</string>
	<key>ProgramArguments</key><array>
		<string>$WORK/parent.sh</string><string>$state</string><string>$childmode</string><string>$exit_after</string>
	</array>
	<key>RunAtLoad</key><true/>
	<key>KeepAlive</key><$keepalive/>
	<key>AbandonProcessGroup</key><$abandon/>
	<key>ThrottleInterval</key><integer>1</integer>
</dict></plist>
PL
	[ "$(id -u)" = 0 ] && chown root:wheel "$plist" && chmod 644 "$plist"

	local t
	t=$(now_ms)
	launchctl bootout "$DOMAIN/$label" >/dev/null 2>&1
	if ! launchctl bootstrap "$DOMAIN" "$plist" 2>"$WORK/$name.err" || ! wait_for 10 test -s "$state"; then
		step "$name" 0 "$t" "job did not start: $(cat "$WORK/$name.err")"
		return
	fi
	local parent child
	parent=$(field "$state" parent)
	child=$(field "$state" child)

	case $ending in
	kill9) kill -9 "$parent" ;;
	bootout) launchctl bootout "$DOMAIN/$label" >/dev/null 2>&1 ;;
	self) wait_for $((exit_after + 5)) sh -c "! ps -p $parent >/dev/null" ;;
	esac
	sleep 3

	local child_alive=no restarted=no
	alive "$child" && child_alive=yes
	[ "$(wc -l <"$state")" -gt 1 ] && restarted=yes
	note "$name: $(head -1 "$state") child_alive_after=$child_alive keepalive_restarted=$restarted"
	local fate=dies
	[ $child_alive = yes ] && fate=survives
	[ $fate = "$expect" ] && ok=1 || ok=0
	step "$name" "$ok" "$t" "child $fate (expected $expect) end=$ending childmode=$childmode keepalive=$keepalive abandon=$abandon child_alive=$child_alive restarted=$restarted"
	launchctl bootout "$DOMAIN/$label" >/dev/null 2>&1
	alive "$child" && kill -9 "$child" 2>/dev/null
}

note "domain=$DOMAIN work=$WORK"
run_case kill9-keepalive plain true false 0 kill9 dies
run_case kill9-abandon plain true true 0 kill9 survives
run_case parent-exits plain false false 1 self dies
run_case bootout plain true false 0 bootout dies
run_case kill9-setsid-child setsid true false 0 kill9 survives
run_case bootout-setsid-child setsid true false 0 bootout survives
