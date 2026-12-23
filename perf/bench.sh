#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Measures how fast one product can be reserved, and fails if a unit is sold twice
# or if the speed falls far below perf/baseline.json.
#   perf/bench.sh [folder for the results]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
results=${1:-$here/results}
mkdir -p "$results"
bin=${CARGO_TARGET_DIR:-$here/../target}/release/lynerrum-bench
rounds=3 seconds=3
[ "${LYNERRUM_LOAD:-short}" = long ] && rounds=5 seconds=8

LYNERRUM_TEST_BENCH=1 "$here/../scripts/test-db.sh" \
    "$bin" --buyers 200 --seconds "$seconds" --rounds "$rounds" | tee "$results/stock.txt"
python3 "$here/check_bench.py" "$results/stock.txt" "$here/baseline.json"
