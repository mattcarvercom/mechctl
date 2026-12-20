#!/bin/sh
# What CI runs: formatting, lints (warnings are errors) and every test.
# Usage: scripts/check.sh
set -eu
cd "$(dirname "$0")/.."
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
echo "all checks passed"
