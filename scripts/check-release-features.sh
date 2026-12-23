#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# The feature `test-support` can make a tenant scope without a credential, so it
# must never reach the program people run.
set -euo pipefail
cd "$(dirname "$0")/.."

# Read into a variable first: a failure of cargo must not look like "not found".
tree=$(cargo tree --locked -p lynerrum -e normal,build,features)
grep -q 'lynerrum-db feature "default"\|lynerrum-db v' <<<"$tree" || {
    echo "lynerrum-db is not in the list, so this check no longer checks anything" >&2
    exit 1
}
if grep -n 'test-support' <<<"$tree"; then
    echo "test-support is switched on in the release program" >&2
    exit 1
fi
echo "The release program has no test support."
