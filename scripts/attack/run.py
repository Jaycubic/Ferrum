#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Attacks a running Lynerrum the way a thief of an online shop would.

    scripts/with-lynerrum.sh python3 scripts/attack/run.py [--only name]

Each attack ends as `passed` (the defence held), `FAILED` (the attack worked) or
`not built yet`. The exit status is 1 if any attack worked. Aim it only at a server
of your own: it changes data and tries to use up stock, coupons and sign-ins.
"""

import argparse
import json
import os
import re
import sys
import time
import traceback
from urllib.parse import urlsplit

import access  # noqa: F401  Importing registers the attacks, in this order.
import money  # noqa: F401
import inputs  # noqa: F401
import browser  # noqa: F401
import login  # noqa: F401
from suite import ATTACKS, Broken, NotBuilt, Target, attack, hold, load

PASSED, FAILED, NOT_BUILT = "passed", "FAILED", "not built yet"


@attack("T7")
def talkative_errors(target):
    """No answer of all the above was an accident or told how Lynerrum works inside"""
    accidents = [str(r) for r in target.client.replies if r.status >= 500 and r.status != 503]
    hold(not accidents, f"{len(accidents)} answers of 500, first: {accidents[:1]}")
    inside = re.compile(r"sqlx|postgres|panicked|\bpg_|\.rs:\d|lynerrum_app|SELECT .* FROM|row-level|constraint", re.I)
    for reply in target.client.replies:
        if reply.status >= 400 and (found := inside.search(reply.text)):
            hold(False, f"{reply} says `{found.group()}`")
    return f"{len(target.client.replies)} answers"


@attack("T15 T16")
def secrets_in_the_log(target):
    """The server's log has no key, password, cookie, address or telephone number"""
    if not target.log:
        raise NotBuilt("no log was given")
    with open(target.log, encoding="utf-8", errors="replace") as file:
        log = file.read()
    hold(log, "the log is empty, so this proves nothing")

    def secrets(value, name=""):
        if isinstance(value, dict):
            for key, inner in value.items():
                yield from secrets(inner, key)
        elif isinstance(value, list):
            for inner in value:
                yield from secrets(inner, name)
        elif isinstance(value, str) and name in SECRET_FIELDS and value:
            yield name, value.partition("=")[2] if name == "cookie" else value

    for name, value in secrets(target.demo):
        hold(value not in log, f"a value of `{name}` from the demo data is in the log")
    found = re.search(r"[\w.+-]+@example\.test|\+919000000000|Bearer \S+", log)
    hold(not found, f"personal data is in the log: {found and found.group()[:6]}...")


SECRET_FIELDS = {"api_key", "limited_api_key", "password", "totp_secret", "cookie", "email", "webhook_secret", "token"}


def run(target, only=None, report=print):
    """Runs the attacks and returns a list of (attack, outcome, note)."""
    results = []
    for one in ATTACKS:
        if only and one.name not in only:
            continue
        start = time.monotonic()
        absent = [family for family in one.families if not target.routes.has(family)]
        try:
            if absent:
                raise NotBuilt(f"no {', '.join(absent)}")
            outcome, note = PASSED, one.run(target) or ""
        except NotBuilt as reason:
            outcome, note = NOT_BUILT, str(reason)
        except Broken as reason:
            outcome, note = FAILED, str(reason)
        except Exception as error:  # An answer of an unexpected shape, or no answer.
            where = traceback.extract_tb(error.__traceback__)[-1]
            outcome, note = FAILED, f"{type(error).__name__}: {error} ({os.path.basename(where.filename)}:{where.lineno})"
        results.append((one, outcome, note))
        report(f"{outcome:<14} {one.name:<28} {time.monotonic() - start:5.1f}s  {note[:300]}")
    return results


def summary(results):
    lines = ["## Attack suite", "", "| Attack | Threats | Result | Note |", "|---|---|---|---|"]
    order = {FAILED: 0, PASSED: 1, NOT_BUILT: 2}
    for one, outcome, note in sorted(results, key=lambda r: order[r[1]]):
        shown = f"**{outcome}**" if outcome == FAILED else outcome
        # Notes quote the server's answers, so nothing in them may act as Markdown.
        safe = re.sub(r"[^\w\s.,:;/()=+%#'-]", " ", note)[:200].replace("\n", " ")
        lines.append(f"| {one.title} | {one.threats} | {shown} | {safe} |")
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description="Attacks a Lynerrum server of your own.")
    parser.add_argument("--base", default=os.environ.get("LYNERRUM_BASE_URL"))
    parser.add_argument("--demo", default=os.environ.get("LYNERRUM_DEMO"))
    parser.add_argument("--log", default=os.environ.get("LYNERRUM_SERVE_LOG"))
    parser.add_argument("--mail", default=os.environ.get("LYNERRUM_MAIL_LOG"), help="where the worker writes mail")
    parser.add_argument("--json", help="also write the results to this file")
    parser.add_argument("--only", action="append", help="the name of one attack; may be repeated")
    args = parser.parse_args()
    if not args.base or not args.demo:
        parser.error("run this through scripts/with-lynerrum.sh, or give --base and --demo")
    if urlsplit(args.base).hostname not in ("127.0.0.1", "localhost", "::1"):
        parser.error("this suite attacks only a server on this machine")
    unknown = set(args.only or []) - {one.name for one in ATTACKS}
    if unknown:
        parser.error(f"no attack is called {', '.join(sorted(unknown))}")

    results = run(Target(args.base, load(args.demo), args.log, args.mail), args.only)
    counts = {kind: sum(outcome == kind for _, outcome, _ in results) for kind in (PASSED, FAILED, NOT_BUILT)}
    print("\n" + ", ".join(f"{count} {kind}" for kind, count in counts.items()))
    if args.json:
        os.makedirs(os.path.dirname(os.path.abspath(args.json)), exist_ok=True)
        with open(args.json, "w", encoding="utf-8") as file:
            json.dump([{"name": one.name, "title": one.title, "threats": one.threats, "outcome": outcome, "note": note}
                       for one, outcome, note in results], file, indent=1)
    if path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(path, "a", encoding="utf-8") as file:
            file.write(summary(results))
    sys.exit(1 if counts[FAILED] else 0)


if __name__ == "__main__":
    main()
