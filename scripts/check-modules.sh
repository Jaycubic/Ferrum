#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Fails if a crate's SQL names the database schema of another module.
#   scripts/check-modules.sh [repository]
#   scripts/check-modules.sh --self-test
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
if [ "${1:-}" = --self-test ]; then
    exec python3 "$here/lib/test_check_modules.py"
fi
exec python3 "$here/lib/check_modules.py" "${1:-$here/..}"
