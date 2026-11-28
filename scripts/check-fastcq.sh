#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mode="${1:-full}"
cd "$root"

case "$mode" in
  quick)
    python3 scripts/validate_probe_matrix.py
    python3 scripts/snapshot_public_api.py
    python3 -m unittest discover -s scripts/tests -p 'test_*.py'
    cargo fmt --all -- --check
    ;;
  full)
    python3 scripts/validate_probe_matrix.py
    python3 scripts/snapshot_public_api.py
    python3 -m unittest discover -s scripts/tests -p 'test_*.py'
    cargo fmt --all -- --check
    cargo clippy --all-targets --all-features -- -D warnings
    cargo test --all-features --locked
    cargo doc --no-deps --all-features --locked
    ;;
  *)
    printf 'usage: %s [quick|full]\n' "$0" >&2
    exit 2
    ;;
esac
