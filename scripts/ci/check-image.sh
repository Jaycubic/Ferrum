#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# The image runs the program as an ordinary user, on a read-only file system,
# and has no shell for an intruder to use.
#   scripts/ci/check-image.sh <image>
set -euo pipefail
image=${1:?usage: scripts/ci/check-image.sh <image>}
engine=${LYNERRUM_CONTAINER_ENGINE:-docker}
safe=(run --rm --read-only --network none --cap-drop ALL --security-opt no-new-privileges)

"$engine" "${safe[@]}" "$image" --version
user=$("$engine" image inspect --format '{{.Config.User}}' "$image")
case $user in "" | 0 | 0:* | root*)
    echo "the image runs as root" >&2
    exit 1 ;;
esac
for shell in /bin/sh /bin/bash /busybox/sh /usr/bin/env; do
    if "$engine" "${safe[@]}" --entrypoint "$shell" "$image" -c true >/dev/null 2>&1; then
        echo "the image has $shell" >&2
        exit 1
    fi
done
echo "The image runs as $user and has no shell."
