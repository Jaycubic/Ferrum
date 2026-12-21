#!/usr/bin/env bash
# Runs a command against a throwaway PostgreSQL 18, then stops it.
#   scripts/test-db.sh cargo test --workspace
set -euo pipefail

name=ferrum-test-pg
engine=${FERRUM_CONTAINER_ENGINE:-podman}

if [ $# -eq 0 ]; then
    echo "usage: scripts/test-db.sh <command> [arguments]" >&2
    exit 2
fi
if "$engine" container inspect "$name" >/dev/null 2>&1; then
    echo "A container named $name already exists. Another test run may be using it." >&2
    echo "If not, stop it with: $engine stop $name" >&2
    exit 1
fi

# The database holds only test data, so it skips fsync.
settings=(-c max_connections=300)
network=(-p 127.0.0.1::5432)
cpus=2
port=5432
# FERRUM_TEST_BENCH=1 is for benchmarks. It keeps normal durability, allows more
# CPU, and listens on the host's loopback address directly, because the port
# proxy of a rootless container would become the thing that is measured.
if [ "${FERRUM_TEST_BENCH:-0}" = 1 ]; then
    cpus=6
    port=54329
    network=(--network host)
    settings+=(-c listen_addresses=127.0.0.1 -c "port=$port")
else
    settings+=(-c fsync=off -c synchronous_commit=off -c full_page_writes=off)
fi

stop() { "$engine" stop -t 5 "$name" >/dev/null 2>&1 || true; }
trap stop EXIT

# --rm: the container and its data go away when it stops.
"$engine" run -d --rm --name "$name" --cpus "$cpus" --memory 1g \
    -e POSTGRES_PASSWORD=ferrum-test \
    -e POSTGRES_INITDB_ARGS=--auth-host=scram-sha-256 "${network[@]}" \
    docker.io/library/postgres:18 "${settings[@]}" >/dev/null

# Asking over TCP skips the temporary server the image runs while it sets up.
ready=0
for _ in $(seq 60); do
    if "$engine" exec "$name" pg_isready -q -h 127.0.0.1 -p "$port" -U postgres; then
        ready=1
        break
    fi
    sleep 0.5
done
if [ "$ready" != 1 ]; then
    echo "PostgreSQL did not start:" >&2
    "$engine" logs "$name" >&2 || true
    exit 1
fi

if [ "$port" = 5432 ]; then
    address=$("$engine" port "$name" 5432/tcp | head -n 1)
else
    address=127.0.0.1:$port
fi
export FERRUM_TEST_ADMIN_URL="postgres://postgres:ferrum-test@${address}/postgres"
# More tests at once than this only wait for the container's CPUs, and time out.
export RUST_TEST_THREADS=${RUST_TEST_THREADS:-4}

"$@"
