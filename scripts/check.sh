#!/usr/bin/env bash
# Every check that needs no database.
set -euo pipefail
cd "$(dirname "$0")/.."

cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check
node design/check-contrast.mjs
