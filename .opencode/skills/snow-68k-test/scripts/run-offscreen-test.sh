#!/bin/bash
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 ]]; then
  echo "usage: $0 ROM [DISK]" >&2
  exit 2
fi

repo=$(git rev-parse --show-toplevel)
binary="$repo/target/release/snowemu"
rom=$1
disk=${2:-}
test_root=$("$(dirname "$0")/prepare-fixture.sh" "$@")
socket="$test_root/snow.sock"
log="$test_root/snow.log"

if [[ ! -x "$binary" ]]; then
  echo "missing release binary; run: cargo build --release -p snow_frontend_egui" >&2
  exit 1
fi

args=(--offscreen="$socket" "$test_root/fixture/rom")
if [[ -n "$disk" ]]; then
  args+=(--floppy "$test_root/fixture/disk")
fi

(cd "$repo" && "$binary" "${args[@]}") >"$log" 2>&1 &
snow_pid=$!
cleanup() {
  kill "$snow_pid" 2>/dev/null || true
  wait "$snow_pid" 2>/dev/null || true
}
trap cleanup EXIT

for _ in $(seq 1 120); do
  [[ -S "$socket" ]] && break
  kill -0 "$snow_pid" 2>/dev/null || {
    cat "$log" >&2
    exit 1
  }
  sleep 0.1
done
[[ -S "$socket" ]] || { cat "$log" >&2; exit 1; }

request() {
  printf '%s\n' "$1" | nc -U "$socket"
}

echo "fixture=$test_root"
echo "status_before=$(request '{"action":"status"}')"
echo "run=$(request '{"command":"Run"}')"
sleep 2
echo "status_after=$(request '{"action":"status"}')"
echo "stop=$(request '{"command":"Stop"}')"
echo "log=$log"
