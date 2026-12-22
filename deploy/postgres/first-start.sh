#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# The PostgreSQL image runs this once, when its data folder is still empty.
set -euo pipefail
run() { psql -qX -v ON_ERROR_STOP=1 -U postgres -d "${1:-postgres}"; }

run </ferrum/roles.sql
run </ferrum/backup-role.sql
for role in owner app worker console backup; do
    # psql would go on with an empty password.
    [ -s "/run/secrets/${role}_password" ] && [ -r "/run/secrets/${role}_password" ] || {
        echo "/run/secrets/${role}_password cannot be read" >&2
        exit 1
    }
    # Read by psql and quoted there, so the password is in no process list.
    # shellcheck disable=SC2016 # psql runs what is between the backquotes.
    printf '\\set password `cat /run/secrets/%s_password`\nALTER ROLE ferrum_%s PASSWORD :%spassword%s;\n' \
        "$role" "$role" "'" "'" | run
done
run <<'SQL'
CREATE DATABASE ferrum OWNER ferrum_owner;
REVOKE ALL ON DATABASE ferrum FROM PUBLIC;
GRANT CONNECT ON DATABASE ferrum TO ferrum_app, ferrum_worker, ferrum_console, ferrum_backup;
SQL
