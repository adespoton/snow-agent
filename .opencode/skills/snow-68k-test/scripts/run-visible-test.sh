#!/bin/bash
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 ]]; then
  echo "usage: $0 ROM [DISK]" >&2
  exit 2
fi

repo=$(git rev-parse --show-toplevel)
binary="$repo/target/release/snowemu"
test_root=$("$(dirname "$0")/prepare-fixture.sh" "$@")

if [[ ! -x "$binary" ]]; then
  echo "missing release binary; run: cargo build --release -p snow_frontend_egui" >&2
  exit 1
fi

args=("$test_root/fixture/rom")
if [[ $# -eq 2 ]]; then
  args+=(--floppy "$test_root/fixture/disk")
fi

echo "fixture=$test_root"
echo "Starting visible Snow. Close the window when manual testing is complete."
cd "$repo"
exec "$binary" "${args[@]}"
