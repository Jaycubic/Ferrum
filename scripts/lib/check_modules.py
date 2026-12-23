# SPDX-License-Identifier: AGPL-3.0-only
"""Finds SQL in one module that names the tables of another.

It reads the text inside Rust string literals, so `orders.len()` in code and an
operation name such as "stock.receive" are not mistaken for tables. Tests may look
anywhere. The schemas `directory` and `platform` are the shared foundation, and
grants in the database already decide who may touch them.
"""

import re
import sys
from pathlib import Path

# The list in docs/architecture.md.
OWNERS = {
    "identity": "lynerrum-identity",
    "catalog": "lynerrum-catalog",
    "pricing": "lynerrum-pricing",
    "payments": "lynerrum-payments",
    "journal": "lynerrum-journal",
    "orders": "lynerrum-orders",
    "trade": "lynerrum-trade",
    "tenancy": "lynerrum-tenancy",
    "extensions": "lynerrum-extensions",
    "reviews": "lynerrum-reviews",
    "storefront": "lynerrum-storefront",
    "stock": "lynerrum-stock",
}
# The benchmark compares ways to keep stock and is never shipped.
EXEMPT = {"lynerrum-bench"}

SQL = re.compile(
    r"\b(SELECT|INSERT\s+INTO|UPDATE|DELETE\s+FROM|TRUNCATE|LOCK\s+TABLE|COPY|MERGE\s+INTO|"
    r"CREATE|ALTER|DROP|GRANT|ANALYZE|CALL|WITH|JOIN|FROM)\s",
    re.IGNORECASE,
)
NAMED = re.compile(r'(?<![\w.$])"?(%s)"?\s*\.\s*"?[a-z_]' % "|".join(OWNERS), re.IGNORECASE)
TOKEN = re.compile(
    r"""//[^\n]*                                  # line comment
      | /\*.*?\*/                                 # block comment
      | b?r(?P<hashes>\#*)"(?P<raw>.*?)"(?P=hashes)
      | b?"(?P<plain>(?:[^"\\]|\\.)*)"
      | b?'(?:[^'\\]|\\.[^']*)'                   # a character, so '"' opens nothing
    """,
    re.VERBOSE | re.DOTALL,
)
TEST_MODULE = re.compile(r"#\[cfg\(test\)\]\s*mod\s+\w+\s*\{")
SQL_COMMENT = re.compile(r"--[^\n]*|/\*.*?\*/", re.DOTALL)


def blank(match):
    """Spaces in place of a match, so that line numbers stay true."""
    return re.sub(r"[^\n]", " ", match.group())


def strings(source):
    for token in TOKEN.finditer(source):
        for group in ("raw", "plain"):
            if token.group(group) is not None:
                yield token.start(group), token.group(group)


def findings_in(crate, path, source):
    if path.suffix == ".sql":
        texts = [(0, source)]
    elif crate == "lynerrum-db" and path.name == "audit.rs":
        # The audit judges the tables of every module.
        return
    else:
        # By custom a test module is the last thing in a file.
        tests = TEST_MODULE.search(source)
        texts = strings(source[: tests.start()] if tests else source)
    for start, text in texts:
        text = SQL_COMMENT.sub(blank, text)
        if path.suffix != ".sql" and not SQL.search(text):
            continue
        for name in NAMED.finditer(text):
            schema = name.group(1).lower()
            if OWNERS[schema] != crate:
                line = source.count("\n", 0, start + name.start()) + 1
                yield f"{path.as_posix()}:{line}: {crate} names `{schema}`, which belongs to {OWNERS[schema]}"


def check(root):
    found = []
    for crate in sorted(p for p in (root / "crates").iterdir() if p.is_dir()):
        if crate.name in EXEMPT:
            continue
        for path in sorted((crate / "src").rglob("*")):
            if path.suffix in {".rs", ".sql"} and path.name != "tests.rs" and "tests" not in path.relative_to(crate).parts:
                source = path.read_text(encoding="utf-8")
                found += findings_in(crate.name, path.relative_to(root), source)
    return found


def main():
    found = check(Path(sys.argv[1]).resolve())
    for line in found:
        print(line, file=sys.stderr)
    if found:
        sys.exit("Ask the owning module through its Rust functions instead.")
    print("Every module names only its own tables.")


if __name__ == "__main__":
    main()
