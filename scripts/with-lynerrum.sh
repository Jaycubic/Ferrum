#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Starts the real program on a throwaway database with invented shops, runs a
# command against it, and stops everything again.
#   scripts/with-lynerrum.sh python3 scripts/attack/run.py
#
# The command finds these in its environment:
#   LYNERRUM_BASE_URL       where the server answers
#   LYNERRUM_DEMO           a file with the shops, their keys and accounts, as JSON
#   LYNERRUM_DEMO_DB_URL    the database, as its administrator, to check the truth
#   LYNERRUM_SERVE_LOG      what the server logged
#   LYNERRUM_MAIL_LOG       the mail that customers and staff would get, in the worker's log
# It may set:
#   LYNERRUM_BIN            the program (default: target/release/lynerrum)
#   LYNERRUM_PORT           the port to use (default: 7420)
#   LYNERRUM_KEEP_LOGS      a folder that receives the logs
#   LYNERRUM_NO_LIMITS=1    serve without rate limits, for load tests and scanners
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)

if [ $# -eq 0 ]; then
    echo "usage: scripts/with-lynerrum.sh <command> [arguments]" >&2
    exit 2
fi
if [ -z "${LYNERRUM_TEST_ADMIN_URL:-}" ]; then
    exec "$here/test-db.sh" "$0" "$@"
fi

bin=${LYNERRUM_BIN:-${CARGO_TARGET_DIR:-$here/../target}/release/lynerrum}
port=${LYNERRUM_PORT:-7420}
if [ ! -x "$bin" ]; then
    echo "$bin is missing. Build it with: cargo build --release --locked -p lynerrum" >&2
    exit 1
fi
if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
    echo "Port $port is taken. Set LYNERRUM_PORT to a free one." >&2
    exit 1
fi

work=$(mktemp -d)
pids=()
finish() {
    local status=$? pid
    trap - EXIT
    for pid in "${pids[@]}"; do kill -TERM "$pid" 2>/dev/null || true; done
    for pid in "${pids[@]}"; do
        for _ in $(seq 100); do
            kill -0 "$pid" 2>/dev/null || break
            sleep 0.1
        done
        if kill -0 "$pid" 2>/dev/null; then
            echo "Lynerrum (process $pid) did not stop within 10 seconds" >&2
            kill -KILL "$pid" || true
            status=1
        fi
    done
    if grep -n 'panicked at' "$work"/*.log 2>/dev/null; then
        echo "Lynerrum panicked" >&2
        status=1
    fi
    if [ -n "${LYNERRUM_KEEP_LOGS:-}" ]; then
        mkdir -p "$LYNERRUM_KEEP_LOGS"
        cp "$work"/*.log "$LYNERRUM_KEEP_LOGS/" 2>/dev/null || true
    fi
    exit "$status"
}
trap finish EXIT

# postgres://user:password@host:port/database
admin=${LYNERRUM_TEST_ADMIN_URL%/*}
address=${admin##*@}
password=$(openssl rand -hex 16)
psql -qX -v ON_ERROR_STOP=1 "$admin/postgres" -f "$here/../crates/lynerrum-db/roles.sql"
psql -qX -v ON_ERROR_STOP=1 "$admin/postgres" <<SQL
ALTER ROLE lynerrum_owner PASSWORD '$password';
ALTER ROLE lynerrum_app PASSWORD '$password';
ALTER ROLE lynerrum_worker PASSWORD '$password';
SELECT format('ALTER ROLE %I PASSWORD %L', rolname, '$password') FROM pg_roles WHERE rolname = 'lynerrum_console'
\gexec
CREATE DATABASE lynerrum_demo OWNER lynerrum_owner;
SQL
export LYNERRUM_OWNER_URL="postgres://lynerrum_owner:$password@$address/lynerrum_demo"
export LYNERRUM_APP_URL="postgres://lynerrum_app:$password@$address/lynerrum_demo"
export LYNERRUM_WORKER_URL="postgres://lynerrum_worker:$password@$address/lynerrum_demo"
# The console answers only at its own name.
export LYNERRUM_CONSOLE_URL="postgres://lynerrum_console:$password@$address/lynerrum_demo"
export LYNERRUM_CONSOLE_HOSTS=console.localhost
LYNERRUM_MASTER_KEY=$(openssl rand -hex 32)
export LYNERRUM_MASTER_KEY

"$bin" migrate
"$bin" demo --yes-this-is-not-production >"$work/demo.json"
jq -e '.version == 1 and (.tenants | length) >= 2' "$work/demo.json" >/dev/null || {
    echo "lynerrum demo did not print what docs/operations/demo-data.md describes" >&2
    exit 1
}
# So that a scanner that cannot choose the Host header sees the first shop.
# 10.0.2.2 is what a container calls this machine: scripts/ci/scan.sh.
for host in 127.0.0.1 10.0.2.2; do
    "$bin" domain add "$(jq -r '.tenants[0].slug' "$work/demo.json")" "$host" >/dev/null
done

# The attacks come from many addresses, which they name as a proxy would.
options=(--listen "127.0.0.1:$port" --trusted-proxy 127.0.0.1)
if [ -f "$here/../web/dist/index.html" ]; then
    # A copy, with the elements beside the pages, as in the image.
    cp -R "$here/../web/dist" "$work/web"
    if [ -f "$here/../elements/dist/lynerrum-elements.js" ]; then
        mkdir -p "$work/web/elements"
        cp "$here/../elements/dist/lynerrum-elements.js" "$work/web/elements/"
    fi
    options+=(--web "$work/web")
fi
[ "${LYNERRUM_NO_LIMITS:-0}" != 1 ] || options+=(--no-rate-limits)
"$bin" serve "${options[@]}" >"$work/serve.out" 2>"$work/serve.log" &
pids+=($!)
# Everybody here is invented, so the log may have their mail.
LYNERRUM_MAIL=log-dev-only "$bin" worker >"$work/worker.out" 2>"$work/worker.log" &
pids+=($!)
ready=0
for _ in $(seq 100); do
    if curl -fs -o /dev/null "http://127.0.0.1:$port/health/ready"; then
        ready=1
        break
    fi
    kill -0 "${pids[0]}" 2>/dev/null || break
    sleep 0.2
done
if [ "$ready" != 1 ]; then
    echo "Lynerrum did not start:" >&2
    tail -n 20 "$work/serve.log" >&2
    exit 1
fi

# The command is a customer, not the operator: it gets no database role and no key.
env -u LYNERRUM_OWNER_URL -u LYNERRUM_APP_URL -u LYNERRUM_WORKER_URL -u LYNERRUM_CONSOLE_URL -u LYNERRUM_MASTER_KEY \
    LYNERRUM_BASE_URL="http://127.0.0.1:$port" \
    LYNERRUM_DEMO="$work/demo.json" \
    LYNERRUM_DEMO_DB_URL="$admin/lynerrum_demo" \
    LYNERRUM_SERVE_LOG="$work/serve.log" \
    LYNERRUM_MAIL_LOG="$work/worker.log" \
    "$@"

for pid in "${pids[@]}"; do
    kill -0 "$pid" 2>/dev/null || {
        echo "Lynerrum (process $pid) ended while it was in use" >&2
        exit 1
    }
done
