#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Proves that a backup can be restored. A backup that was never restored is a hope.
#
#   LYNERRUM_ADMIN_URL=... scripts/restore-drill.sh <file.dump>
#       restores a real copy into a throwaway database, checks it, and drops it.
#   scripts/with-lynerrum.sh scripts/restore-drill.sh
#       tests the scripts themselves with invented shops.
#
# A machine without the client tools of PostgreSQL 18 borrows them from its image,
# with podman or what LYNERRUM_CONTAINER_ENGINE names.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
began=$(date +%s)
work=$(mktemp -d)
database=lynerrum_drill_$(date -u +%Y%m%d%H%M%S)_$$

# pg_dump refuses a server that is newer than itself.
run() {
    local folder=$1 script=$2 version
    shift 2
    version=$(pg_dump --version 2>/dev/null | sed -E 's/^[^0-9]*([0-9]+).*/\1/' || true)
    if [ "${version:-0}" -ge 18 ]; then
        "$here/$script" "$@"
    else
        "${LYNERRUM_CONTAINER_ENGINE:-podman}" run --rm --network host --user 0 \
            --env LYNERRUM_BACKUP_URL --env LYNERRUM_ADMIN_URL \
            --volume "$here:/lynerrum:ro" --volume "$folder:$folder" \
            --entrypoint "/lynerrum/$script" docker.io/library/postgres:18 "$@"
    fi
}

if [ $# -eq 0 ]; then
    : "${LYNERRUM_DEMO_DB_URL:?name a file, or run this through scripts/with-lynerrum.sh}"
    export LYNERRUM_ADMIN_URL=$LYNERRUM_DEMO_DB_URL
    password=$(openssl rand -hex 16)
    role=$here/../deploy/postgres/backup-role.sql
    psql -qX -v ON_ERROR_STOP=1 "$LYNERRUM_ADMIN_URL" -f "$role" -c "ALTER ROLE lynerrum_backup PASSWORD '$password'"
    # Something to lose: a receipt of stock in a shop.
    key=$(jq -r '.tenants[0].api_key' "$LYNERRUM_DEMO")
    curl -fsS -o /dev/null "$LYNERRUM_BASE_URL/v1/stock/receipts" -H "Authorization: Bearer $key" \
        -H "Idempotency-Key: drill-$database" \
        -d '{"variant_id":"00000000-0000-4000-8000-000000000001","location_id":"00000000-0000-4000-8000-000000000002","quantity":7}'
    address=${LYNERRUM_ADMIN_URL##*@}
    copy=$(LYNERRUM_BACKUP_URL="postgres://lynerrum_backup:$password@$address" run "$work" backup.sh "$work/copies")
    set -- "$copy"
    # The role that copies must not be able to write.
    if psql -qX "postgres://lynerrum_backup:$password@$address" -c "SET default_transaction_read_only = off" \
        -c "DELETE FROM stock.pool" 2>/dev/null; then
        echo "the backup role can delete" >&2
        exit 1
    fi
fi
if [ -n "${LYNERRUM_ADMIN_URL_FILE:-}" ]; then
    LYNERRUM_ADMIN_URL=$(cat "$LYNERRUM_ADMIN_URL_FILE")
    export LYNERRUM_ADMIN_URL
    unset LYNERRUM_ADMIN_URL_FILE
fi
: "${LYNERRUM_ADMIN_URL:?set LYNERRUM_ADMIN_URL to an administrator of PostgreSQL}"

# An argument can be seen by every user of the machine, so the password goes into the
# environment. psql does not take a whole address from there.
hide_password() {
    address=$1
    if [[ $1 =~ ^([a-z]+://[^:/@?]+):([^@]*)@(.*)$ ]]; then
        address=${BASH_REMATCH[1]}@${BASH_REMATCH[3]}
        local password=${BASH_REMATCH[2]//\\/\\\\}
        PGPASSWORD=$(printf '%b' "${password//%/\\x}")
        export PGPASSWORD
    fi
}
hide_password "$LYNERRUM_ADMIN_URL"

# The name has this script's own prefix and the time, so it is never a real one.
drop() {
    psql -qX --dbname="$address" -c "DROP DATABASE IF EXISTS $database WITH (FORCE)" || true
}
trap drop EXIT
folder=$(cd "$(dirname "$1")" && pwd)
run "$folder" restore.sh "$folder/$(basename "$1")" "$database"

server=${address%%\?*}
restored=${server%/*}/$database${address#"$server"}
# As in the program's own check: `directory` and `tenancy` are kept from the shops by
# their grants, not by row security.
unprotected=$(psql -XAtq --dbname="$restored" -v ON_ERROR_STOP=1 -c "
    SELECT string_agg(c.oid::regclass::text, ' ') FROM pg_class AS c
    JOIN pg_attribute AS a ON a.attrelid = c.oid AND a.attname = 'tenant_id' AND NOT a.attisdropped
    JOIN pg_namespace AS n ON n.oid = c.relnamespace
    WHERE c.relkind = 'r' AND n.nspname NOT IN ('directory', 'tenancy') AND NOT (c.relrowsecurity AND c.relforcerowsecurity)")
if [ -n "$unprotected" ]; then
    echo "these restored tables have lost their row security: $unprotected" >&2
    exit 1
fi
open=$(psql -XAtq --dbname="$restored" -v ON_ERROR_STOP=1 -c "
    SELECT string_agg(c.oid::regclass::text, ' ') FROM pg_class AS c
    JOIN pg_namespace AS n ON n.oid = c.relnamespace
    WHERE c.relkind = 'r' AND n.nspname IN ('directory', 'tenancy')
      AND has_table_privilege('lynerrum_app', c.oid, 'SELECT, INSERT, UPDATE, DELETE')")
if [ -n "$open" ]; then
    echo "the shops' role can reach these restored tables: $open" >&2
    exit 1
fi
echo "Restored and checked in $(($(date +%s) - began)) seconds. Write the date and this time in your log."
