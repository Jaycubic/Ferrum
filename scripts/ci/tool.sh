#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Installs the checking tools CI uses, at fixed versions with fixed checksums.
#   scripts/ci/tool.sh <directory> <tool>...
# There is one list for CI and for a developer's machine. To raise a version, copy
# the checksum the project publishes with its release, and read the release notes.
# Leave new releases a week before using them: a stolen release is usually found
# within days.
set -euo pipefail

if [ $# -lt 2 ]; then
    echo "usage: scripts/ci/tool.sh <directory> <tool>..." >&2
    exit 2
fi
if [ "$(uname -sm)" != "Linux x86_64" ]; then
    echo "These downloads are for Linux on x86_64 only." >&2
    exit 1
fi
mkdir -p "$1"
to=$(cd "$1" && pwd)
shift
github=https://github.com

for tool in "$@"; do
    case $tool in
    actionlint)
        url=$github/rhysd/actionlint/releases/download/v1.7.12/actionlint_1.7.12_linux_amd64.tar.gz
        sum=8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8 ;;
    cargo-audit)
        url=$github/rustsec/rustsec/releases/download/cargo-audit%2Fv0.23.0/cargo-audit-x86_64-unknown-linux-musl-v0.23.0.tgz
        sum=4f01c74ed84b2dffd0b1d37012a62cdf2a92c96e25bdf8eec7fcc0d4d3eb7811 ;;
    cargo-deny)
        url=$github/EmbarkStudios/cargo-deny/releases/download/0.22.3/cargo-deny-0.22.3-x86_64-unknown-linux-musl.tar.gz
        sum=f035cdae94653ba549241b4ef9e442b35649e9f7f5c1ee462381571763a9ff8c ;;
    gitleaks)
        url=$github/gitleaks/gitleaks/releases/download/v8.30.1/gitleaks_8.30.1_linux_x64.tar.gz
        sum=551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb ;;
    k6)
        url=$github/grafana/k6/releases/download/v2.4.0/k6-v2.4.0-linux-amd64.tar.gz
        sum=5a5ecf23529ccf93135bc7e5b0c1cd5126ecf5f2672e22eed1556a0ab74abb87 ;;
    shellcheck)
        url=$github/koalaman/shellcheck/releases/download/v0.12.0/shellcheck-v0.12.0.linux.x86_64.tar.gz
        sum=11b3672390576d2dc9d7172d52d51a90f917100b07e0f840a1a96bcc6bc9294e ;;
    trivy)
        url=$github/aquasecurity/trivy/releases/download/v0.77.0/trivy_0.77.0_Linux-64bit.tar.gz
        sum=c9504e6ff8184b91e8e7266c84ad8538f76347f1e5488e07cb083855883cd9a6 ;;
    zizmor)
        url=$github/zizmorcore/zizmor/releases/download/v1.33.1/zizmor-x86_64-unknown-linux-gnu.tar.gz
        sum=3e6a301c7a820a2501915f5a9de8c0486da82bdec7965f068477538a98743d43 ;;
    *)
        echo "unknown tool: $tool" >&2
        exit 2 ;;
    esac
    work=$(mktemp -d)
    curl -fsSL --retry 3 --proto '=https' -o "$work/archive" "$url"
    if ! echo "$sum  $work/archive" | sha256sum --check --status; then
        echo "$tool: the download does not have the expected checksum" >&2
        exit 1
    fi
    mkdir "$work/files"
    tar -xzf "$work/archive" -C "$work/files"
    # Archives differ in layout, but each holds one program with the tool's name.
    program=$(find "$work/files" -type f -name "$tool" | head -n 1)
    if [ -z "$program" ]; then
        echo "$tool: not found in its archive" >&2
        exit 1
    fi
    install -m 0755 "$program" "$to/$tool"
    echo "$tool installed"
done
