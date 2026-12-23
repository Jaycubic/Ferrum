#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Checks what must be true in the database whatever happened. Each file in
# perf/invariants is one query that returns the rows that break the rule, and says
# in its first lines which tables it reads:
#   -- rule: what must be true
#   -- needs: schema.table schema.table
# A schema without the table it needs is a failure: the table was renamed, and the
# rule would silently stop being checked.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: "${LYNERRUM_DEMO_DB_URL:?run this through scripts/with-lynerrum.sh}"
sql() { psql -XAtq -v ON_ERROR_STOP=1 "$LYNERRUM_DEMO_DB_URL" "$@"; }
# Without this, a database that does not answer would look like one without tables.
sql -c "SELECT 1" >/dev/null || { echo "FAILED         the database does not answer"; exit 1; }

status=0
for file in "$here"/invariants/*.sql; do
    rule=$(sed -n 's/^-- rule: //p' "$file")
    ready=1
    # shellcheck disable=SC2013 # The names are words, several to a line.
    for table in $(sed -n 's/^-- needs: //p' "$file"); do
        there=$(sql -c "SELECT to_regclass('$table') IS NOT NULL")
        if [ "$there" = t ]; then
            continue
        fi
        ready=0
        there=$(sql -c "SELECT to_regnamespace('${table%%.*}') IS NOT NULL")
        if [ "$there" = t ]; then
            echo "FAILED         $rule: there is no table $table. Update perf/invariants/$(basename "$file")"
            status=1
        else
            echo "not built yet  $rule"
        fi
        break
    done
    [ "$ready" = 1 ] || continue
    if ! broken=$(sql -f "$file" 2>&1); then
        echo "FAILED         $rule: $(head -n 1 <<<"$broken")"
        status=1
    elif [ -n "$broken" ]; then
        echo "FAILED         $rule: $(wc -l <<<"$broken") rows, first: $(head -n 1 <<<"$broken")"
        status=1
    else
        echo "ok             $rule"
    fi
done
exit "$status"
