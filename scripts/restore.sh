#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Puts a copy made by backup.sh into a NEW database and checks every row count.
#   LYNERRUM_ADMIN_URL=postgres://postgres:...@host/postgres \
#       scripts/restore.sh <file.dump> <name of the new database>
# LYNERRUM_ADMIN_URL_FILE may name a file that holds the address instead.
# It never writes into a database that exists. When the new one is good, point
# Lynerrum at it, and delete the old one later: docs/operations/backup-and-restore.md.
set -euo pipefail

if [ $# -ne 2 ]; then
    echo "usage: scripts/restore.sh <file.dump> <new database>" >&2
    exit 2
fi
if [ -n "${LYNERRUM_ADMIN_URL_FILE:-}" ]; then
    LYNERRUM_ADMIN_URL=$(cat "$LYNERRUM_ADMIN_URL_FILE")
fi
: "${LYNERRUM_ADMIN_URL:?set LYNERRUM_ADMIN_URL to an administrator of PostgreSQL}"
dump=$1 database=$2 base=${1%.dump}
if ! [[ $database =~ ^[a-z][a-z0-9_]{0,62}$ ]]; then
    echo "the name of a database here has lower-case letters, digits and _" >&2
    exit 2
fi
folder=$(cd "$(dirname "$dump")" && pwd)
(cd "$folder" && sha256sum --check --quiet "$(basename "$base").sha256") || {
    echo "$dump is damaged or is not the file that was made" >&2
    exit 1
}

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
server=${address%%\?*}
options=${address#"$server"}
server=${server%/*}
admin() { psql -XAtq -v ON_ERROR_STOP=1 --dbname="$1" "${@:2}"; }
if [ "$(admin "$address" -c "SELECT 1 FROM pg_database WHERE datname = '$database'")" = 1 ]; then
    echo "the database $database exists already. Choose another name." >&2
    exit 1
fi
# Also every other role that owns something in the copy.
owners=$(pg_restore --schema-only --file=- "$dump" | sed -nE 's/^ALTER .* OWNER TO ([a-z_]+);$/\1/p' | sort -u)
for role in lynerrum_app lynerrum_worker $owners; do
    if [ "$(admin "$address" -c "SELECT 1 FROM pg_roles WHERE rolname = '$role'")" != 1 ]; then
        echo "the role $role is missing: run crates/lynerrum-db/roles.sql first" >&2
        exit 1
    fi
done

admin "$address" -c "CREATE DATABASE $database OWNER lynerrum_owner" \
    -c "REVOKE ALL ON DATABASE $database FROM PUBLIC" \
    -c "GRANT CONNECT ON DATABASE $database TO lynerrum_app, lynerrum_worker"
for role in lynerrum_console lynerrum_backup; do
    if [ "$(admin "$address" -c "SELECT 1 FROM pg_roles WHERE rolname = '$role'")" = 1 ]; then
        admin "$address" -c "GRANT CONNECT ON DATABASE $database TO $role"
    fi
done
# --exit-on-error: a copy with a hole in it is not a restored database.
pg_restore --dbname="$server/$database$options" --exit-on-error --single-transaction "$dump"
admin "$server/$database$options" -c ANALYZE

wrong=0
while IFS='|' read -r table expected; do
    # The names come from the checked file and were quoted by nobody, so check them.
    [[ $table =~ ^[a-z_0-9]+\.[a-z_0-9]+$ ]] || { echo "strange table name: $table" >&2; exit 1; }
    found=$(admin "$server/$database$options" -c "SELECT count(*) FROM \"${table%%.*}\".\"${table#*.}\"")
    if [ "$found" != "$expected" ]; then
        echo "$table has $found rows instead of $expected" >&2
        wrong=1
    fi
done <"$base.rows"
[ "$wrong" = 0 ] || exit 1
echo "$database has every row of $(wc -l <"$base.rows") tables."
