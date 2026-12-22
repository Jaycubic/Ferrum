# SPDX-License-Identifier: AGPL-3.0-only
"""Compares the output of lynerrum-bench with the stored baseline.

    python3 perf/check_bench.py <output> <baseline.json>
    python3 perf/check_bench.py --self-test
"""

import json
import os
import re
import sys

ROW = re.compile(r"^(\w+)\s+(\d+)\s+([\d.]+)\s+([\d.]+)\s+(\d+)\s+(\d+)$")


def medians(text):
    _, found, table = text.partition("\nmedian of ")
    rows = {m[1]: m for m in map(ROW.match, table.splitlines()) if m}
    if not found or not {"units", "counter"} <= set(rows):
        raise SystemExit("the benchmark did not print its table of medians")
    return {name: {"per_second": int(m[2]), "p99_ms": float(m[4]), "errors": int(m[5]), "oversold": int(m[6])}
            for name, m in rows.items()}


def problems(rows, baseline):
    units, counter = rows["units"], rows["counter"]
    floor = int(baseline["units_per_second"] * baseline["lowest_share"])
    if units["oversold"]:
        yield f"{units['oversold']} units were sold twice"
    if units["errors"]:
        yield f"{units['errors']} buyers got an error"
    if units["per_second"] < floor:
        yield f"{units['per_second']} reservations per second, and at least {floor} are expected"
    # Both ran on the same machine in the same minutes, so this holds on any machine.
    if units["per_second"] < counter["per_second"] * baseline["lowest_against_counter"]:
        yield f"slower than one simple counter: {units['per_second']} against {counter['per_second']} per second"


def self_test():
    text = "x\nmedian of 3 rounds\nstrategy  per-second  p50-ms\ncounter 1000 1.0 2.0 0 0\nunits {} 1.0 2.0 {} {}\n"
    base = {"units_per_second": 1000, "lowest_share": 0.5, "lowest_against_counter": 0.8}
    for row, expected in (((1500, 0, 0), 0), ((1500, 0, 1), 1), ((1500, 3, 0), 1), ((700, 0, 0), 1), ((400, 0, 0), 2)):
        assert len(list(problems(medians(text.format(*row)), base))) == expected, row
    print("ok")


def main():
    if sys.argv[1:] == ["--self-test"]:
        return self_test()
    with open(sys.argv[1], encoding="utf-8") as output, open(sys.argv[2], encoding="utf-8") as stored:
        rows, baseline = medians(output.read()), json.load(stored)
    found = list(problems(rows, baseline))
    if path := os.environ.get("GITHUB_STEP_SUMMARY"):
        with open(path, "a", encoding="utf-8") as file:
            file.write("## Reserving one product\n\n| Way | Per second | p99, ms | Errors | Oversold |\n|---|---:|---:|---:|---:|\n")
            for name, r in rows.items():
                file.write(f"| {name} | {r['per_second']} | {r['p99_ms']} | {r['errors']} | {r['oversold']} |\n")
            file.write(f"\nBaseline for `units`: {baseline['units_per_second']} per second, measured on {baseline['measured_on']}.\n")
            file.writelines(f"\n**{problem}**\n" for problem in found)
    for problem in found:
        print(problem, file=sys.stderr)
    sys.exit(1 if found else 0)


if __name__ == "__main__":
    main()
