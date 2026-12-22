#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Migrations that others may have run are never changed, renamed or removed: their
# databases would no longer match, and `lynerrum migrate` would refuse to go on.
#   scripts/check-migrations.sh [commit to compare with]
set -euo pipefail
cd "$(dirname "$0")/.."
base=${1:-origin/main}
folder=crates/lynerrum-db/migrations

# From where this work began, so that newer migrations on main do not look removed.
start=$(git merge-base "$base" HEAD)
changed=$(git diff --name-status --no-renames --diff-filter=a "$start" -- "$folder")
if [ -n "$changed" ]; then
    echo "These migrations are already on the main branch. Add a new one instead:" >&2
    echo "$changed" >&2
    exit 1
fi
twice=$(git ls-files "$folder" | sed -E 's#.*/([0-9]+)_.*#\1#' | sort | uniq -d)
if [ -n "$twice" ]; then
    echo "Two migrations have the same number: $twice" >&2
    exit 1
fi
echo "Migrations are only added."
