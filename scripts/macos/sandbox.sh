#!/bin/bash
# Runs an isolated gpui-box + unprivileged --sandbox helperd + real sing-box on macOS without
# touching ~/Library/Application Support/gpui-box, ~/Library/Logs/gpui-box, SCPreferences, or
# SCDynamicStore. Also captures window screenshots and dumps the Accessibility tree.
#
#   scripts/macos/sandbox.sh start [--dir <dir>] [--fresh] [--no-build] [debug|release]
#   scripts/macos/sandbox.sh status [--dir <dir>]
#   scripts/macos/sandbox.sh screenshot [out.png] [--dir <dir>]
#   scripts/macos/sandbox.sh ax-tree [--dir <dir>]
#   scripts/macos/sandbox.sh logs [--dir <dir>]
#   scripts/macos/sandbox.sh stop [--dir <dir>]
#
# sing-box comes from $SING_BOX, default .cache/bin/sing-box.
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cmd="${1:-}"
[ -n "$cmd" ] || { echo "usage: $0 <start|status|screenshot|ax-tree|logs|stop> [--dir <dir>] ..." >&2; exit 2; }
shift

dir="$root/target/sandbox"
profile="debug"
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
        debug | release)
            profile="$1"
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
socket="$dir/helper.sock"

pid_alive() {
    [ -f "$1" ] || return 1
    local pid
    pid="$(cat "$1" 2>/dev/null || true)"
    [ -n "$pid" ] && kill -0 "$pid" 2>/dev/null
}

window_info() {
    local pid="$1"
    swift - "$pid" <<'SWIFT'
import CoreGraphics
import Foundation

guard CommandLine.arguments.count > 1, let targetPid = Int32(CommandLine.arguments[1]) else {
    exit(2)
}
let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID) as? [[String: Any]] ?? []
for w in list {
    guard let ownerPid = w[kCGWindowOwnerPID as String] as? Int32, ownerPid == targetPid else { continue }
    let layer = w[kCGWindowLayer as String] as? Int ?? -1
    if layer != 0 { continue }
    guard let wid = w[kCGWindowNumber as String] as? Int else { continue }
    let bounds = w[kCGWindowBounds as String] as? [String: Any] ?? [:]
    let x = Int((bounds["X"] as? Double) ?? 0)
    let y = Int((bounds["Y"] as? Double) ?? 0)
    let width = Int((bounds["Width"] as? Double) ?? 0)
    let height = Int((bounds["Height"] as? Double) ?? 0)
    if width < 100 || height < 100 { continue }
    print("\(wid) \(x),\(y) \(width)x\(height)")
    exit(0)
}
exit(1)
SWIFT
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
    rm -f "$socket"
}

do_start() {
    local singbox="${SING_BOX:-$root/.cache/bin/sing-box}"
    [ -x "$singbox" ] || { echo "missing sing-box at $singbox (set SING_BOX)" >&2; exit 1; }

    local bin_dir="$root/target/$profile"
    local app_bin="$bin_dir/gpui-box"
    local helper_bin="$bin_dir/gpui-box-helper"
    if [ "$no_build" -eq 0 ] || [ ! -x "$app_bin" ] || [ ! -x "$helper_bin" ]; then
        local flags=()
        [ "$profile" = release ] && flags=(--release)
        # helperd on its own: built with app, it would get the features app enables in shared dependencies.
        cargo build --manifest-path "$root/Cargo.toml" -p helperd ${flags[@]+"${flags[@]}"} >&2
        cargo build --manifest-path "$root/Cargo.toml" -p app ${flags[@]+"${flags[@]}"} >&2
    fi

    do_stop
    if [ "$fresh" -eq 1 ]; then
        rm -rf "$dir/data" "$dir/state" "$dir/logs"
    fi
    mkdir -p "$dir/data" "$dir/state" "$dir/logs"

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

    GPUI_BOX_DATA_DIR="$dir/data" \
    GPUI_BOX_LOG_DIR="$dir/logs" \
    GPUI_BOX_HELPER_ENDPOINT="$socket" \
    GPUI_BOX_SANDBOX=1 \
    nohup "$app_bin" \
        </dev/null >"$dir/logs/app-stdout.log" 2>"$dir/logs/app-stderr.log" &
    local apid=$!
    echo "$apid" > "$app_pid_file"

    local info=""
    for _ in $(seq 1 150); do
        if ! kill -0 "$apid" 2>/dev/null; then
            echo "gpui-box exited early:" >&2
            cat "$dir/logs/app-stderr.log" >&2
            do_stop
            exit 1
        fi
        if info="$(window_info "$apid" 2>/dev/null)"; then
            break
        fi
        sleep 0.1
    done
    [ -n "$info" ] || { echo "timed out waiting for gpui-box window (pid $apid)" >&2; exit 1; }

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
        local apid
        apid="$(cat "$app_pid_file")"
        local info
        info="$(window_info "$apid" 2>/dev/null || echo 'no-window')"
        echo "app_pid=$apid (running) window=$info"
    else
        echo "app=stopped"
    fi
}

do_screenshot() {
    pid_alive "$app_pid_file" || { echo "sandbox gpui-box is not running in $dir" >&2; exit 1; }
    local apid
    apid="$(cat "$app_pid_file")"
    local info
    info="$(window_info "$apid")" || { echo "no visible window for pid $apid" >&2; exit 1; }
    local wid="${info%% *}"
    local target="${out_path:-$dir/shot.png}"
    mkdir -p "$(dirname "$target")"
    if ! screencapture -x -o -l "$wid" "$target"; then
        echo "screencapture failed; grant Screen Recording permission in System Settings -> Privacy & Security -> Screen & System Audio Recording" >&2
        exit 1
    fi
    echo "$target"
}

do_ax_tree() {
    pid_alive "$app_pid_file" || { echo "sandbox gpui-box is not running in $dir" >&2; exit 1; }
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
    screenshot) do_screenshot ;;
    ax-tree) do_ax_tree ;;
    logs) do_logs ;;
    stop) do_stop ;;
    *) echo "unknown command: $cmd" >&2; exit 2 ;;
esac
