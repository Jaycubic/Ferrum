#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Runs the load scenarios, one after the other, and then asks the database whether
# every promise was kept.
#   scripts/with-lynerrum.sh perf/run.sh [scenario]...
# LYNERRUM_LOAD=long runs them longer and harder, as every night.
# LYNERRUM_RESULTS is the folder for the results (default: perf/results).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: "${LYNERRUM_BASE_URL:?run this through scripts/with-lynerrum.sh}"
export LYNERRUM_RESULTS=${LYNERRUM_RESULTS:-$here/results}
mkdir -p "$LYNERRUM_RESULTS"
[ $# -gt 0 ] || set -- stock browse checkout wholesale flash-sale

known=$(curl -fs "$LYNERRUM_BASE_URL/openapi.json" | jq -r '.paths | keys[]')
built() {
    local path
    for path in "$@"; do
        grep -qE "^$path(/|\$)" <<<"$known" || { missing=$path; return 1; }
    done
    if [ "$1" != /v1/stock ] && jq -e .minimal "$LYNERRUM_DEMO" >/dev/null; then
        missing="lynerrum demo"
        return 1
    fi
}

table=$LYNERRUM_RESULTS/summary.md
printf '## Load tests (%s)\n\n| Scenario | Measure | Result | Limit | |\n|---|---|---|---|---|\n' "${LYNERRUM_LOAD:-short}" >"$table"
status=0
for scenario in "$@"; do
    case $scenario in
    stock) needed=(/v1/stock) ;;
    browse) needed=(/shop/info /shop/products) ;;
    checkout | flash-sale) needed=(/shop/cart /shop/checkout) ;;
    wholesale) needed=(/trade/catalog /trade/quote /trade/orders) ;;
    *) echo "unknown scenario: $scenario" >&2; exit 2 ;;
    esac
    if ! built "${needed[@]}"; then
        echo "$scenario: not built yet ($missing)"
        echo "| $scenario | not built yet: $missing | | | |" >>"$table"
        continue
    fi
    k6 run --quiet --no-usage-report "$here/$scenario.js" || {
        status=1
        echo "$scenario FAILED" >&2
        echo "| $scenario | the run as a whole | | | **FAILED** |" >>"$table"
    }
    cat "$LYNERRUM_RESULTS/$scenario.md" >>"$table" || status=1
done

"$here/invariants.sh" | tee "$LYNERRUM_RESULTS/invariants.txt" || status=1
{
    printf '\n### What the database says afterwards\n\n```text\n'
    cat "$LYNERRUM_RESULTS/invariants.txt"
    printf '```\n'
} >>"$table"
[ -z "${GITHUB_STEP_SUMMARY:-}" ] || cat "$table" >>"$GITHUB_STEP_SUMMARY"
exit "$status"
