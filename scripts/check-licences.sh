#!/usr/bin/env bash
# SPDX-License-Identifier: AGPL-3.0-only
# Every source file names its licence near the top, and it is the right one for
# its place: LICENSING.md explains the split.
set -euo pipefail
cd "$(dirname "$0")/.."

bad=0
while IFS= read -r file; do
    [ -f "$file" ] || continue
    case $file in
    clients/* | elements/* | design/* | examples/*) licence=Apache-2.0 ;;
    *) licence=AGPL-3.0-only ;;
    esac
    # Vite writes this file itself.
    case $file in */vite-env.d.ts | *.min.js) continue ;; esac
    if ! grep -qF "SPDX-License-Identifier: $licence" <(head -n 5 "$file"); then
        echo "$file: needs 'SPDX-License-Identifier: $licence' in its first lines" >&2
        bad=1
    fi
done < <(git ls-files --cached --others --exclude-standard -- \
    '*.rs' '*.sql' '*.sh' '*.py' '*.ts' '*.tsx' '*.js' '*.mjs' '*.cjs' '*.css' 'Containerfile')
[ "$bad" = 0 ] && echo "Every source file names the right licence."
exit "$bad"
