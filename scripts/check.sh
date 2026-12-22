#!/bin/sh
# What CI runs: formatting, lints (warnings are errors) and every test.
# Usage: scripts/check.sh
set -eu
cd "$(dirname "$0")/.."
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
# every translation covers real texts and keeps its {placeholders}
python3 scripts/i18n.py check
echo "all checks passed"
