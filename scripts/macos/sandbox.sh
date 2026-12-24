#!/bin/bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cmd="${1:-}"
[ -n "$cmd" ] || { echo "usage: $0 <start|status|drive|screenshot|ax-tree|logs|stop> [--dir <dir>] ..." >&2; exit 2; }
shift

dir="$root/target/sandbox"
no_build=0
fresh=0
out_path=""
while [ $# -gt 0 ]; do
    case "$1" in
        --dir)
            [ $# -ge 2 ] || { echo "--dir needs a value" >&2; exit 2; }
            dir="$2"
            shift 2
            ;;
        --fresh)
            fresh=1
            shift
            ;;
        --no-build)
            no_build=1
            shift
            ;;
        *)
            if [ "$cmd" = screenshot ] && [ -z "$out_path" ]; then
                out_path="$1"
                shift
            else
                echo "unknown argument: $1" >&2
                exit 2
            fi
            ;;
    esac
done

case "$dir" in
    /*) ;;
    *) dir="$root/$dir" ;;
esac

helper_pid_file="$dir/helperd.pid"
app_pid_file="$dir/app.pid"
subscriptions_pid_file="$dir/subscriptions.pid"
socket="$dir/helper.sock"
driver="$dir/driver.sock"

pid_alive() {
    [ -f "$1" ] || return 1
    local pid
    pid="$(cat "$1" 2>/dev/null || true)"
    [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null
}

drive() {
    pid_alive "$app_pid_file" || { echo "sandbox MonoBox is not running in $dir" >&2; exit 1; }
    local replies
    replies="$(/usr/bin/nc -U "$driver")"
    printf '%s\n' "$replies"
    ! grep -q '^{"ok":false' <<<"$replies"
}

dump_ax_tree() {
    local pid="$1"
    swift - "$pid" <<'SWIFT'
import ApplicationServices
import Foundation

guard CommandLine.arguments.count > 1, let targetPid = Int32(CommandLine.arguments[1]) else {
    exit(2)
}
if !AXIsProcessTrusted() {
    fputs("Accessibility permission is not granted for this terminal (System Settings -> Privacy & Security -> Accessibility).\n", stderr)
    exit(1)
}
func attr(_ el: AXUIElement, _ key: String) -> AnyObject? {
    var value: AnyObject?
    let err = AXUIElementCopyAttributeValue(el, key as CFString, &value)
    return err == .success ? value : nil
}
var count = 0
let maxLines = 300
func walk(_ el: AXUIElement, _ depth: Int) {
    if count >= maxLines || depth > 25 { return }
    let role = (attr(el, kAXRoleAttribute) as? String) ?? "?"
    let title = (attr(el, kAXTitleAttribute) as? String) ?? ""
    let desc = (attr(el, kAXDescriptionAttribute) as? String) ?? ""
    let val = (attr(el, kAXValueAttribute) as? String) ?? ""
    let label = !title.isEmpty ? title : (!desc.isEmpty ? desc : val)
    let indent = String(repeating: "  ", count: depth)
    print("\(indent)\(role) \"\(label)\"")
    count += 1
    if let children = attr(el, kAXChildrenAttribute) as? [AXUIElement] {
        for c in children { walk(c, depth + 1) }
    }
}
let app = AXUIElementCreateApplication(targetPid)
walk(app, 0)
if count >= maxLines { print("... (cut at \(maxLines) lines)") }
SWIFT
}

stop_one() {
    local file="$1"
    [ -f "$file" ] || return 0
    local pid
    pid="$(cat "$file" 2>/dev/null || true)"
    rm -f "$file"
    [ -n "$pid" ] || return 0
    if kill -0 "$pid" 2>/dev/null; then
        kill -TERM "$pid" 2>/dev/null || true
        for _ in $(seq 1 50); do
            kill -0 "$pid" 2>/dev/null || return 0
            sleep 0.1
        done
        kill -KILL "$pid" 2>/dev/null || true
    fi
}

do_stop() {
    stop_one "$app_pid_file"
    stop_one "$helper_pid_file"
    stop_one "$subscriptions_pid_file"
    rm -f "$socket" "$driver"
}

do_start() {
    local singbox="${SING_BOX:-$root/.cache/bin/sing-box}"
    [ -x "$singbox" ] || { echo "missing sing-box at $singbox (set SING_BOX)" >&2; exit 1; }

    local bin_dir="$root/target/debug"
    local app_bin="$bin_dir/monobox"
    local helper_bin="$bin_dir/monobox-helper"
    if [ "$no_build" -eq 0 ] || [ ! -x "$app_bin" ] || [ ! -x "$helper_bin" ]; then
        (cd "$root" && cargo build -p helperd && cargo build -p app --features driver) >&2
    fi

    do_stop
    ! nc -z 127.0.0.1 18081 2>/dev/null || { echo "port 18081 is in use" >&2; exit 1; }
    if [ "$fresh" -eq 1 ]; then
        rm -rf "$dir/data" "$dir/state" "$dir/logs"
    fi
    mkdir -p "$dir/data" "$dir/state" "$dir/logs"
    [ -e "$dir/data/profiles.json" ] || cp -R "$root/scripts/macos/sandbox/data/." "$dir/data"

    local shipped="$dir/app/Resources/helper"
    mkdir -p "$dir/app/MacOS" "$shipped"
    ln -sf "$app_bin" "$dir/app/MacOS/monobox"
    ln -sf "$helper_bin" "$shipped/monobox-helper"
    ln -sf "$singbox" "$shipped/sing-box"
    echo 'exit 1' > "$shipped/helper.sh"
    rm -rf "$dir/app/Resources/docs"
    mkdir -p "$dir/app/Resources/docs"
    [ ! -d "$root/.cache/docs/sing-box" ] || cp -R "$root/.cache/docs/sing-box" "$dir/app/Resources/docs/sing-box"
    cp -R "$root/agent-docs" "$dir/app/Resources/docs/monobox"

    nohup python3 -I "$root/scripts/macos/sandbox/subscriptions.py" \
        </dev/null >"$dir/logs/subscriptions.log" 2>&1 &
    echo "$!" > "$subscriptions_pid_file"
    curl --silent --fail --retry 30 --retry-delay 0 --retry-connrefused --retry-max-time 5 --output /dev/null http://127.0.0.1:18081/recover \
        || { cat "$dir/logs/subscriptions.log" >&2; do_stop; exit 1; }

    nohup "$helper_bin" \
        --uid "$(id -u)" \
        --socket "$socket" \
        --state-dir "$dir/state" \
        --log-dir "$dir/logs" \
        --core "$singbox" \
        --sandbox \
        </dev/null >"$dir/logs/helperd-stdout.log" 2>"$dir/logs/helperd-stderr.log" &
    local hpid=$!
    echo "$hpid" > "$helper_pid_file"

    local ready=0
    for _ in $(seq 1 100); do
        if ! kill -0 "$hpid" 2>/dev/null; then
            echo "helperd exited early:" >&2
            cat "$dir/logs/helperd-stderr.log" >&2
            exit 1
        fi
        if "$helper_bin" ping "$socket" >/dev/null 2>&1; then
            ready=1
            break
        fi
        sleep 0.1
    done
    [ "$ready" -eq 1 ] || { echo "timed out waiting for helperd on $socket" >&2; do_stop; exit 1; }

    MONOBOX_DATA_DIR="$dir/data" \
    MONOBOX_LOG_DIR="$dir/logs" \
    MONOBOX_HELPER_ENDPOINT="$socket" \
    MONOBOX_SANDBOX=1 \
    GPUI_KIT_DRIVER="socket:$driver" \
    nohup "$dir/app/MacOS/monobox" \
        </dev/null >"$dir/logs/app-stdout.log" 2>"$dir/logs/app-stderr.log" &
    local apid=$!
    echo "$apid" > "$app_pid_file"

    local info=""
    for _ in $(seq 1 150); do
        if ! kill -0 "$apid" 2>/dev/null; then
            echo "MonoBox exited early:" >&2
            cat "$dir/logs/app-stderr.log" >&2
            do_stop
            exit 1
        fi
        if [ -S "$driver" ] && info="$(drive <<<windows)" && [[ "$info" == *'"id"'* ]]; then
            break
        fi
        info=""
        sleep 0.1
    done
    [ -n "$info" ] || { echo "timed out waiting for MonoBox window (pid $apid)" >&2; exit 1; }

    echo "sandbox=$dir"
    echo "helperd_pid=$hpid"
    echo "app_pid=$apid"
    echo "window=$info"
}

do_status() {
    echo "sandbox=$dir"
    if pid_alive "$helper_pid_file"; then
        echo "helperd_pid=$(cat "$helper_pid_file") (running)"
    else
        echo "helperd=stopped"
    fi
    if pid_alive "$app_pid_file"; then
        echo "app_pid=$(cat "$app_pid_file") (running) window=$(drive <<<windows)"
    else
        echo "app=stopped"
    fi
}

do_screenshot() {
    local target="${out_path:-$dir/shot.png}"
    mkdir -p "$(dirname "$target")"
    drive <<<"screenshot \"$target\"" >&2
    echo "$target"
}

do_ax_tree() {
    pid_alive "$app_pid_file" || { echo "sandbox MonoBox is not running in $dir" >&2; exit 1; }
    dump_ax_tree "$(cat "$app_pid_file")"
}

do_logs() {
    for f in "$dir"/logs/*.log; do
        [ -f "$f" ] || continue
        echo "== $f =="
        tail -n 30 "$f"
    done
}

case "$cmd" in
    start) do_start ;;
    status) do_status ;;
    drive) drive ;;
    screenshot) do_screenshot ;;
    ax-tree) do_ax_tree ;;
    logs) do_logs ;;
    stop) do_stop ;;
    *) echo "unknown command: $cmd" >&2; exit 2 ;;
esac
