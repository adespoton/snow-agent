#!/bin/bash
set -euo pipefail

if [[ $# -lt 1 || $# -gt 2 ]]; then
  echo "usage: $0 ROM [DISK]" >&2
  exit 2
fi

rom=$1
disk=${2:-}
if [[ ! -f "$rom" ]]; then
  echo "ROM not found: $rom" >&2
  exit 1
fi
if [[ -n "$disk" && ! -f "$disk" ]]; then
  echo "disk not found: $disk" >&2
  exit 1
fi

root=$(mktemp -d "${TMPDIR:-/tmp/}snow-68k-test.XXXXXX")
mkdir -p "$root/fixture"
cp -p "$rom" "$root/fixture/rom"
if [[ -n "$disk" ]]; then
  cp -p "$disk" "$root/fixture/disk"
fi

{
  echo "created=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "source_rom=$rom"
  shasum -a 256 "$root/fixture/rom"
  if [[ -n "$disk" ]]; then
    echo "source_disk=$disk"
    shasum -a 256 "$root/fixture/disk"
  fi
} > "$root/MANIFEST"

echo "$root"
