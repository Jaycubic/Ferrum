#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# A release is a commit of the main branch, and its tag is the version in Cargo.toml.
#   scripts/ci/check-tag.sh v1.2.3
set -euo pipefail
cd "$(dirname "$0")/../.."
tag=${1:?usage: scripts/ci/check-tag.sh <tag>}
version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' Cargo.toml)
if [ "$tag" != "v$version" ]; then
    echo "The tag is $tag, but Cargo.toml has version $version" >&2
    exit 1
fi
if ! git merge-base --is-ancestor HEAD origin/main; then
    echo "$tag is not on the main branch" >&2
    exit 1
fi
echo "Lynerrum $version"
