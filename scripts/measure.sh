#!/usr/bin/env bash
# measure.sh — resource measurements for asweep against the SPEC §12 budget (Linux/macOS).
# Usage:  ./scripts/measure.sh [path-to-asweep] [--reps N] [--scan-harness ID] [--session SEL]
# Uses /usr/bin/time -v where available; falls back to bash time + /proc polling.

set -euo pipefail

BIN="${1:-target/release/asweep}"
REPS=5
SCAN_HARNESS="opencode"
SESSION="last"
while [[ $# -gt 0 ]]; do
    case "$1" in
        --reps) REPS="$2"; shift 2 ;;
        --scan-harness) SCAN_HARNESS="$2"; shift 2 ;;
        --session) SESSION="$2"; shift 2 ;;
        *) BIN="$1"; shift ;;
    esac
done

if [[ ! -x "$BIN" ]]; then
    echo "binary not found or not executable: $BIN" >&2
    exit 1
fi

# Max RSS in MB of a command run via /usr/bin/time -v ("Maximum resident set size" is in KB).
max_rss_mb() {
    if [[ -x /usr/bin/time ]]; then
        /usr/bin/time -f "%e %M" "$@" 2>/tmp/asweep-time.$$ | tail -1 | awk '{printf "%.2f", $2/1024}'
    else
        # Fallback: poll VmHWM from /proc while running.
        "$@" >/dev/null 2>&1 &
        local pid=$! peak=0
        while kill -0 "$pid" 2>/dev/null; do
            local cur
            cur=$(awk '/VmHWM/ {print $2}' "/proc/$pid/status" 2>/dev/null || echo 0)
            [[ "$cur" =~ ^[0-9]+$ ]] && (( cur > peak )) && peak=$cur
            sleep 0.01
        done
        wait "$pid" || true
        awk -v k="$peak" 'BEGIN {printf "%.2f", k/1024}'
    fi
}

TIME_BIN=""
if [[ -x /usr/bin/time ]]; then TIME_BIN="/usr/bin/time"; fi

echo "=== asweep resource measurements (§12) ==="
echo "binary: $BIN ($(du -h "$BIN" | cut -f1))   (budget <= 7 MB target / 10 cap)"

# Cold start --help: wall time best-of-N and peak RSS.
best_ms=999999999
for _ in $(seq "$REPS"); do
    if [[ -n "$TIME_BIN" ]]; then
        ms=$("$TIME_BIN" -f "%e" "$BIN" --help 2>&1 >/dev/null | tail -1 | awk '{printf "%.0f", $1*1000}')
    else
        t0=$(date +%s%N); "$BIN" --help >/dev/null; t1=$(date +%s%N)
        ms=$(( (t1 - t0) / 1000000 ))
    fi
    (( ms < best_ms )) && best_ms=$ms
done
rss_help=$(max_rss_mb "$BIN" --help)
echo "cold start --help:      ${best_ms} ms   (budget <= 15 target / 40 cap)"
echo "peak RSS --help:        ${rss_help} MB  (budget <= 5 target / 10 cap)"

# Scan on a real harness.
if [[ -n "$SCAN_HARNESS" ]]; then
    "$BIN" scan --harness "$SCAN_HARNESS" --session "$SESSION" --json >/dev/null 2>&1 || true # warm-up
    if [[ -n "$TIME_BIN" ]]; then
        read -r secs rss <<<"$("$TIME_BIN" -f "%e %M" "$BIN" scan --harness "$SCAN_HARNESS" --session "$SESSION" --json 2>&1 >/dev/null | tail -1)"
        ms=$(awk -v s="$secs" 'BEGIN {printf "%.0f", s*1000}')
        mb=$(awk -v k="$rss" 'BEGIN {printf "%.2f", k/1024}')
    else
        t0=$(date +%s%N); "$BIN" scan --harness "$SCAN_HARNESS" --session "$SESSION" --json >/dev/null 2>&1 || true; t1=$(date +%s%N)
        ms=$(( (t1 - t0) / 1000000 ))
        mb=$(max_rss_mb "$BIN" scan --harness "$SCAN_HARNESS" --session "$SESSION" --json)
    fi
    echo "scan ${SCAN_HARNESS} time:      ${ms} ms   (budget <= 700 target / 2000 cap)"
    echo "peak RSS scan:          ${mb} MB   (budget <= 25 typical / 40 cap; worst-case 70/120)"
fi

# run idle: CPU% and RSS while the wrapper waits for a sleeping agent.
tmpdir=$(mktemp -d)
export ASWEEP_HOME="$tmpdir/home"
if command -v ping >/dev/null 2>&1; then
    "$BIN" run --harness none --auto --json -- sleep 5 >/dev/null 2>&1 &
    pid=$!
    peak=0
    cpu0=$(awk '{print $14+$15}' "/proc/$pid/stat" 2>/dev/null || echo 0)
    t0=$(date +%s%N)
    while kill -0 "$pid" 2>/dev/null; do
        cur=$(awk '/VmHWM/ {print $2}' "/proc/$pid/status" 2>/dev/null || echo 0)
        [[ "$cur" =~ ^[0-9]+$ ]] && (( cur > peak )) && peak=$cur
        sleep 0.5
    done
    t1=$(date +%s%N)
    cpu1=$(awk '{print $14+$15}' "/proc/$pid/stat" 2>/dev/null || echo "$cpu0")
    wait "$pid" || true
    wall_s=$(awk -v a="$t0" -v b="$t1" 'BEGIN {printf "%.3f", (b-a)/1e9}')
    cpu_pct=$(awk -v c0="$cpu0" -v c1="$cpu1" -v w="$wall_s" 'BEGIN {hz=100; printf "%.3f", ((c1-c0)/hz)/w*100}')
    rss_mb=$(awk -v k="$peak" 'BEGIN {printf "%.2f", k/1024}')
    echo "run idle peak RSS:      ${rss_mb} MB  (budget <= 8 target / 15 cap)"
    echo "run idle avg CPU:       ${cpu_pct}%   (budget ~= 0 target / 0.3 cap)"
else
    echo "run idle measurement skipped (no ping/sleep agent available)"
fi

rm -rf "$tmpdir"