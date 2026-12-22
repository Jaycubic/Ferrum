#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Opens the pages of the Store on a pretend phone and holds them to the budget.
#   npm ci --prefix perf/lighthouse --ignore-scripts
#   scripts/with-lynerrum.sh perf/lighthouse/run.sh [folder for the results]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: "${LYNERRUM_BASE_URL:?run this through scripts/with-lynerrum.sh}"
mkdir -p "${1:-$here/results}"
LYNERRUM_RESULTS=$(cd "${1:-$here/results}" && pwd)
export LYNERRUM_RESULTS LHCI_BUILD_CONTEXT__CURRENT_HASH=local

kind=$(curl -s -o /dev/null -w '%{http_code} %{content_type}' -H 'Accept: text/html' "$LYNERRUM_BASE_URL/")
case $kind in
200*html*) ;;
*)
    echo "not built yet: Lynerrum does not serve pages ($kind)" | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
    exit 0
    ;;
esac
# The home page, the first category and the first product, as the shop itself lists
# them. The shop's own address is mapped to 127.0.0.1.
paths=$(curl -fs "$LYNERRUM_BASE_URL/sitemap.xml" | grep -oE '/[cp]/[a-z0-9-]+' || true)
LYNERRUM_PAGES=$(jq -cnR --arg base "$LYNERRUM_BASE_URL" \
    '[inputs] | ["/", first(.[] | select(startswith("/c/"))), first(.[] | select(startswith("/p/")))] | map($base + .)' <<<"$paths")
export LYNERRUM_PAGES
cd "$LYNERRUM_RESULTS"
status=0
"$here/node_modules/.bin/lhci" autorun --config="$here/lighthouserc.cjs" || status=1
{
    echo "## The shop on a phone"
    echo
    echo "| Page | Performance | Accessibility | Best practices | Search |"
    echo "|---|---:|---:|---:|---:|"
    jq -r '.[] | select(.isRepresentativeRun) | "| \(.url | sub("^https?://[^/]+"; "")) | \(.summary | [.performance, .accessibility, ."best-practices", .seo] | map(. * 100 | round | tostring) | join(" | ")) |"' manifest.json
} | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}" || true
exit "$status"
