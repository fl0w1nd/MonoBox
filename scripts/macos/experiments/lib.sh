# Shared helpers for the macOS lifecycle experiments. Source it; bash 3.2 compatible.
# Every step prints one JSON line: {"step","ok","ms","detail"}, like `selftest`.

EXP_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
EXP_LABEL_PREFIX="dev.gpuibox.exp"

now_ms() { python3 -c 'import time; print(int(time.time() * 1000))'; }

# step <name> <ok:0|1> <start_ms> <detail>
step() {
	local end
	end=$(now_ms)
	python3 -c 'import json, sys
print(json.dumps({"step": sys.argv[1], "ok": sys.argv[2] == "1", "ms": int(sys.argv[4]) - int(sys.argv[3]), "detail": sys.argv[5]}, ensure_ascii=False))' \
		"$1" "$2" "$3" "$end" "$4" | tee -a "$EXP_LOG"
}

# note <text>: free-form observation, also a JSON line so the log stays parseable.
note() {
	python3 -c 'import json, sys; print(json.dumps({"note": sys.argv[1]}, ensure_ascii=False))' "$1" | tee -a "$EXP_LOG"
}

# exp_init <name>: creates target/experiments/<name>-<timestamp>/ and sets EXP_DIR/EXP_LOG.
exp_init() {
	EXP_DIR="$EXP_ROOT/target/experiments/$1-$(date +%Y%m%d-%H%M%S)$( [ "$(id -u)" = 0 ] && echo -root )"
	mkdir -p "$EXP_DIR"
	EXP_LOG="$EXP_DIR/steps.jsonl"
	: >"$EXP_LOG"
	note "$(sw_vers -productVersion) $(sw_vers -buildVersion) uid=$(id -u) dir=$EXP_DIR"
}

# wait_for <timeout_s> <command...>: polls every 0.2 s until the command succeeds.
wait_for() {
	local deadline=$(( $(date +%s) + $1 ))
	shift
	while [ "$(date +%s)" -le "$deadline" ]; do
		"$@" >/dev/null 2>&1 && return 0
		sleep 0.2
	done
	return 1
}

# alive <pid>: ps instead of kill -0, which reports EPERM for root processes.
alive() { ps -p "$1" -o pid= >/dev/null 2>&1; }

# exp_finish: under sudo, hand the experiment output back to the invoking user.
exp_finish() {
	if [ "$(id -u)" = 0 ] && [ -n "${SUDO_UID:-}" ] && [ -n "${EXP_DIR:-}" ]; then
		chown -R "$SUDO_UID:${SUDO_GID:-staff}" "$EXP_DIR" "$EXP_ROOT/target/experiments" 2>/dev/null
	fi
}
