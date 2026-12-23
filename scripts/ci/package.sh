#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Packs the program, the web files and what is needed to run them on a server.
#   scripts/ci/package.sh <version> <arch> <files> <output folder>
set -euo pipefail
cd "$(dirname "$0")/../.."
[ $# -eq 4 ] || { echo "usage: scripts/ci/package.sh <version> <arch> <files> <output>" >&2; exit 2; }
name=lynerrum-$1-linux-$2
work=$(mktemp -d)
mkdir -p "$work/$name/scripts" "$4"
cp -R "$3/." "$work/$name/"
cp -R deploy LICENSE LICENSES README.md SECURITY.md "$work/$name/"
cp crates/lynerrum-db/roles.sql "$work/$name/deploy/"
cp scripts/backup.sh scripts/restore.sh scripts/restore-drill.sh "$work/$name/scripts/"
# The same files give the same archive, whoever packs them and whenever.
when=${SOURCE_DATE_EPOCH:-$(git log -1 --format=%ct)}
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$when" -C "$work" -cf - "$name" | gzip -n >"$4/$name.tar.gz"
echo "$4/$name.tar.gz"
