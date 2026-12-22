#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Runs one public scanner against a Lynerrum of our own.
#   scripts/with-lynerrum.sh scripts/ci/scan.sh <schemathesis|zap-api|zap-baseline> <results> [short|long]
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
: "${LYNERRUM_BASE_URL:?run this through scripts/with-lynerrum.sh}"
scanner=${1:?usage: scan.sh <scanner> <results folder> [short|long]}
mkdir -p "${2:?name a folder for the results}"
results=$(cd "$2" && pwd)
length=${3:-short}
engine=${LYNERRUM_CONTAINER_ENGINE:-podman}
# What ZAP may use, in whole gigabytes.
gigabytes=${LYNERRUM_SCAN_GIGABYTES:-2}
zap=ghcr.io/zaproxy/zaproxy:2.17.1@sha256:d0fa70b1d435b883ed66ab97f8b50a5406dc75e9fbaeef80a8884293c8f9437c
schemathesis=docker.io/schemathesis/schemathesis:4.36.4@sha256:b1974efe09adc29826a6cf7377bc972504c8f138a814706fb43bf86bc737073c
# The strongest key of an invented shop on a throwaway database.
key=$(jq -r '.tenants[0].api_key' "$LYNERRUM_DEMO")

# ZAP listens on every address and asks for no password. On the machine of a
# workflow, which nobody else can reach, that is harmless. Elsewhere ZAP gets a
# network of its own, where 10.0.2.2 is this machine's 127.0.0.1.
network=host
target=$LYNERRUM_BASE_URL
if [ "$engine" = podman ]; then
    network=slirp4netns:allow_host_loopback=true
    target=${LYNERRUM_BASE_URL/127.0.0.1/10.0.2.2}
fi
run_zap() {
    cp "$here/../../.github/zap/rules.tsv" "$results/rules.tsv"
    # ZAP plans with a quarter of the machine, not of its container, and is killed
    # when it takes that. So it is told: half for ZAP, half for Python and the browser.
    # In a rootless container, root is the user who started it.
    "$engine" run --rm --network "$network" --user root --memory "${gigabytes}g" --env ZAP_AUTH_HEADER_VALUE \
        -v "$results:/zap/wrk:rw" "$zap" "$@" -z "-Xmx$((gigabytes * 512))m"
}

case $scanner in
schemathesis)
    examples=15
    [ "$length" = long ] && examples=150
    "$engine" run --rm --network host --memory 1g \
        --env SCHEMATHESIS_HOOKS=/hooks.py -v "$here/schemathesis_hooks.py:/hooks.py:ro" "$schemathesis" run "$LYNERRUM_BASE_URL/openapi.json" \
        --header "Authorization: Bearer $key" \
        --checks not_a_server_error,status_code_conformance,content_type_conformance,response_schema_conformance,ignored_auth \
        --max-examples "$examples" --workers 2 --request-timeout 25 --seed 7400 | tee "$results/schemathesis.txt"
    ;;
zap-api)
    # -I: warnings are in the report. Only the rules marked FAIL stop the build.
    ZAP_AUTH_HEADER_VALUE="Bearer $key" run_zap zap-api-scan.py -t "$target/openapi.json" -f openapi \
        -I -c rules.tsv -r zap-api.html -J zap-api.json
    ;;
zap-baseline)
    kind=$(curl -s -o /dev/null -w '%{http_code} %{content_type}' -H 'Accept: text/html' "$LYNERRUM_BASE_URL/")
    case $kind in
    200*html*) ;;
    *) echo "not built yet: Lynerrum does not serve pages ($kind)"; exit 0 ;;
    esac
    minutes=1
    [ "$length" = long ] && minutes=5
    run_zap zap-baseline.py -t "$target/" -j -m "$minutes" -I -c rules.tsv -r zap-baseline.html -J zap-baseline.json
    ;;
*)
    echo "unknown scanner: $scanner" >&2
    exit 2
    ;;
esac
