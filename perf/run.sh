#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Runs the load scenarios, one after the other, and then asks the database whether
# every promise was kept.
#   scripts/with-ferrum.sh perf/run.sh [scenario]...
# FERRUM_LOAD=long runs them longer and harder, as every night.
# FERRUM_RESULTS is the folder for the results (default: perf/results).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: "${FERRUM_BASE_URL:?run this through scripts/with-ferrum.sh}"
export FERRUM_RESULTS=${FERRUM_RESULTS:-$here/results}
mkdir -p "$FERRUM_RESULTS"
[ $# -gt 0 ] || set -- stock browse checkout wholesale flash-sale

known=$(curl -fs "$FERRUM_BASE_URL/openapi.json" | jq -r '.paths | keys[]')
built() {
    local path
    for path in "$@"; do
        grep -qE "^$path(/|\$)" <<<"$known" || { missing=$path; return 1; }
    done
    if [ "$1" != /v1/stock ] && jq -e .minimal "$FERRUM_DEMO" >/dev/null; then
        missing="ferrum demo"
        return 1
    fi
}

table=$FERRUM_RESULTS/summary.md
printf '## Load tests (%s)\n\n| Scenario | Measure | Result | Limit | |\n|---|---|---|---|---|\n' "${FERRUM_LOAD:-short}" >"$table"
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
    cat "$FERRUM_RESULTS/$scenario.md" >>"$table" || status=1
done

"$here/invariants.sh" | tee "$FERRUM_RESULTS/invariants.txt" || status=1
{
    printf '\n### What the database says afterwards\n\n```text\n'
    cat "$FERRUM_RESULTS/invariants.txt"
    printf '```\n'
} >>"$table"
[ -z "${GITHUB_STEP_SUMMARY:-}" ] || cat "$table" >>"$GITHUB_STEP_SUMMARY"
exit "$status"
