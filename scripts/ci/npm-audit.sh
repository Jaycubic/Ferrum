#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Known holes in what browsers receive, and the registry's signatures of everything
# that is installed. No package may run a script while it is installed.
set -euo pipefail
cd "$(dirname "$0")/../.."
found=0
while IFS= read -r lock; do
    found=1
    folder=$(dirname "$lock")
    echo "== $folder"
    npm --prefix "$folder" ci --ignore-scripts --no-audit --no-fund
    npm --prefix "$folder" audit --omit=dev --audit-level=low
    npm --prefix "$folder" audit signatures
done < <(git ls-files '*package-lock.json')
[ "$found" = 1 ] || echo "There are no npm packages yet."
