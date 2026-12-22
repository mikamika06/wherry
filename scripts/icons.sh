#!/usr/bin/env bash
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
sizes="16 24 32 48 64 128 256 512 1024"
mac=""
for s in 16 32 64 128 256 512 1024; do mac="$mac $(( (s * 824 + 512) / 1024 ))"; done
cargo run -q -p wherry --example app_icon -- "$tmp" $sizes $mac
python3 "$root/scripts/icons.py" "$tmp" "$root/crates/wherry/assets"
