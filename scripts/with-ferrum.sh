#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Starts the real program on a throwaway database with invented shops, runs a
# command against it, and stops everything again.
#   scripts/with-ferrum.sh python3 scripts/attack/run.py
#
# The command finds these in its environment:
#   FERRUM_BASE_URL       where the server answers
#   FERRUM_DEMO           a file with the shops, their keys and accounts, as JSON
#   FERRUM_DEMO_DB_URL    the database, as its administrator, to check the truth
#   FERRUM_SERVE_LOG      what the server logged
#   FERRUM_MAIL_LOG       the mail that customers and staff would get, in the worker's log
# It may set:
#   FERRUM_BIN            the program (default: target/release/ferrum)
#   FERRUM_PORT           the port to use (default: 7420)
#   FERRUM_KEEP_LOGS      a folder that receives the logs
#   FERRUM_NO_LIMITS=1    serve without rate limits, for load tests and scanners
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)

if [ $# -eq 0 ]; then
    echo "usage: scripts/with-ferrum.sh <command> [arguments]" >&2
    exit 2
fi
if [ -z "${FERRUM_TEST_ADMIN_URL:-}" ]; then
    exec "$here/test-db.sh" "$0" "$@"
fi

bin=${FERRUM_BIN:-${CARGO_TARGET_DIR:-$here/../target}/release/ferrum}
port=${FERRUM_PORT:-7420}
if [ ! -x "$bin" ]; then
    echo "$bin is missing. Build it with: cargo build --release --locked -p ferrum" >&2
    exit 1
fi
if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
    echo "Port $port is taken. Set FERRUM_PORT to a free one." >&2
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
            echo "Ferrum (process $pid) did not stop within 10 seconds" >&2
            kill -KILL "$pid" || true
            status=1
        fi
    done
    if grep -n 'panicked at' "$work"/*.log 2>/dev/null; then
        echo "Ferrum panicked" >&2
        status=1
    fi
    if [ -n "${FERRUM_KEEP_LOGS:-}" ]; then
        mkdir -p "$FERRUM_KEEP_LOGS"
        cp "$work"/*.log "$FERRUM_KEEP_LOGS/" 2>/dev/null || true
    fi
    exit "$status"
}
trap finish EXIT

# postgres://user:password@host:port/database
admin=${FERRUM_TEST_ADMIN_URL%/*}
address=${admin##*@}
password=$(openssl rand -hex 16)
psql -qX -v ON_ERROR_STOP=1 "$admin/postgres" -f "$here/../crates/ferrum-db/roles.sql"
psql -qX -v ON_ERROR_STOP=1 "$admin/postgres" <<SQL
ALTER ROLE ferrum_owner PASSWORD '$password';
ALTER ROLE ferrum_app PASSWORD '$password';
ALTER ROLE ferrum_worker PASSWORD '$password';
SELECT format('ALTER ROLE %I PASSWORD %L', rolname, '$password') FROM pg_roles WHERE rolname = 'ferrum_console'
\gexec
CREATE DATABASE ferrum_demo OWNER ferrum_owner;
SQL
export FERRUM_OWNER_URL="postgres://ferrum_owner:$password@$address/ferrum_demo"
export FERRUM_APP_URL="postgres://ferrum_app:$password@$address/ferrum_demo"
export FERRUM_WORKER_URL="postgres://ferrum_worker:$password@$address/ferrum_demo"
# The console answers only at its own name.
export FERRUM_CONSOLE_URL="postgres://ferrum_console:$password@$address/ferrum_demo"
export FERRUM_CONSOLE_HOSTS=console.localhost
FERRUM_MASTER_KEY=$(openssl rand -hex 32)
export FERRUM_MASTER_KEY

"$bin" migrate
"$bin" demo --yes-this-is-not-production >"$work/demo.json"
jq -e '.version == 1 and (.tenants | length) >= 2' "$work/demo.json" >/dev/null || {
    echo "ferrum demo did not print what docs/operations/demo-data.md describes" >&2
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
    if [ -f "$here/../elements/dist/ferrum-elements.js" ]; then
        mkdir -p "$work/web/elements"
        cp "$here/../elements/dist/ferrum-elements.js" "$work/web/elements/"
    fi
    options+=(--web "$work/web")
fi
[ "${FERRUM_NO_LIMITS:-0}" != 1 ] || options+=(--no-rate-limits)
"$bin" serve "${options[@]}" >"$work/serve.out" 2>"$work/serve.log" &
pids+=($!)
# Everybody here is invented, so the log may have their mail.
FERRUM_MAIL=log-dev-only "$bin" worker >"$work/worker.out" 2>"$work/worker.log" &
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
    echo "Ferrum did not start:" >&2
    tail -n 20 "$work/serve.log" >&2
    exit 1
fi

# The command is a customer, not the operator: it gets no database role and no key.
env -u FERRUM_OWNER_URL -u FERRUM_APP_URL -u FERRUM_WORKER_URL -u FERRUM_CONSOLE_URL -u FERRUM_MASTER_KEY \
    FERRUM_BASE_URL="http://127.0.0.1:$port" \
    FERRUM_DEMO="$work/demo.json" \
    FERRUM_DEMO_DB_URL="$admin/ferrum_demo" \
    FERRUM_SERVE_LOG="$work/serve.log" \
    FERRUM_MAIL_LOG="$work/worker.log" \
    "$@"

for pid in "${pids[@]}"; do
    kill -0 "$pid" 2>/dev/null || {
        echo "Ferrum (process $pid) ended while it was in use" >&2
        exit 1
    }
done
