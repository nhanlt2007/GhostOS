#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
python3 scripts/test-release.py
cargo fmt --all --check
cargo check --locked --workspace --all-targets
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo run --locked -p ghost-cli -- demo
cargo run --locked -p ghost-cli -- bench
