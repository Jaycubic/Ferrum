#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Copies the whole database into one file, with a checksum and row counts beside it.
#   LYNERRUM_BACKUP_URL=postgres://lynerrum_backup:...@host/lynerrum scripts/backup.sh <folder>
# LYNERRUM_BACKUP_URL_FILE may name a file that holds the address instead.
# LYNERRUM_BACKUP_KEEP_DAYS deletes this script's own copies that are older (default:
# never).
#
# The copy does NOT contain LYNERRUM_MASTER_KEY, on purpose. Without that key, names,
# addresses and gateway secrets in the copy cannot be read, by a thief or by you.
# Keep the key somewhere else: docs/operations/backup-and-restore.md.
set -euo pipefail
umask 077

folder=${1:?usage: scripts/backup.sh <folder>}
if [ -n "${LYNERRUM_BACKUP_URL_FILE:-}" ]; then
    LYNERRUM_BACKUP_URL=$(cat "$LYNERRUM_BACKUP_URL_FILE")
fi
: "${LYNERRUM_BACKUP_URL:?set LYNERRUM_BACKUP_URL or LYNERRUM_BACKUP_URL_FILE}"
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
hide_password "$LYNERRUM_BACKUP_URL"
mkdir -p "$folder"

name=lynerrum-$(date -u +%Y%m%dT%H%M%SZ)
partial=$folder/.$name.partial
trap 'rm -f "$partial" "$partial.rows"' EXIT

# One snapshot for the copy and the counts, so that they agree while the shop is
# open. psql keeps the snapshot alive until pg_dump has finished.
coproc KEEPER { psql -XAtq -v ON_ERROR_STOP=1 --dbname="$address"; }
keeper=$KEEPER_PID
echo "BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY; SELECT pg_export_snapshot();" >&"${KEEPER[1]}"
read -r -t 30 snapshot <&"${KEEPER[0]}" || { echo "cannot read the database" >&2; exit 1; }

pg_dump --dbname="$address" --format=custom --compress=zstd:3 --snapshot="$snapshot" --file="$partial"

cat >&"${KEEPER[1]}" <<'SQL'
SELECT format('SELECT %L, count(*) FROM %I.%I', n.nspname || '.' || c.relname, n.nspname, c.relname)
FROM pg_class AS c JOIN pg_namespace AS n ON n.oid = c.relnamespace
WHERE c.relkind = 'r' AND n.nspname !~ '^(pg_|information_schema)'
ORDER BY n.nspname, c.relname
\gexec
\echo done
\q
SQL
while read -r line <&"${KEEPER[0]}"; do
    [ "$line" != "done" ] || break
    echo "$line"
done >"$partial.rows"
wait "$keeper"

# It must be readable as an archive, and hold the tables it claims to hold.
pg_restore --list "$partial" >/dev/null
[ -s "$partial.rows" ] || { echo "the database has no tables, so this is no backup" >&2; exit 1; }

mv "$partial" "$folder/$name.dump"
mv "$partial.rows" "$folder/$name.rows"
(cd "$folder" && sha256sum "$name.dump" "$name.rows" >"$name.sha256")
sync "$folder/$name.dump"
echo "$folder/$name.dump"

if [ -n "${LYNERRUM_BACKUP_KEEP_DAYS:-}" ]; then
    # Only after a new copy is safe, and only files with this script's names.
    find "$folder" -maxdepth 1 -type f -regextype posix-extended \
        -regex '.*/lynerrum-[0-9]{8}T[0-9]{6}Z\.(dump|rows|sha256)' \
        -mtime "+$LYNERRUM_BACKUP_KEEP_DAYS" -delete
fi
