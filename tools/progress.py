#!/usr/bin/env python3
# SPDX-FileCopyrightText: 2026 Mohamed Hammad <Mohamed.Hammad@SpacecraftSoftware.org>
# SPDX-License-Identifier: GPL-3.0-or-later
"""Print the Standard §17.1 progress block from the requirement trace.

The denominator is the specification's requirement set, vendored as
contract/sdd/requirements.json: every baselined requirement (not a draft) of
each milestone, minus the units contract/trace.toml excludes with a reason.
The numerator is the requirements contract/trace.toml marks verified, by a
test that exists in the tree or by a dated attestation. A figure is never
estimated (Standard §17.1).

    python3 tools/progress.py           print the block
    python3 tools/progress.py --check   verify every trace entry resolves;
                                        exit 1 on an unknown id or a test
                                        reference that names no function
"""

from __future__ import annotations

import json
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MILESTONES = ["M0.0", "M0", "M1", "M2", "M3", "M4"]
NAMES = {
    "M0.0": "Datum: the executable contract",
    "M0": "Keel: the foundation",
    "M1": "Hull: the daily-driver release",
    "M2": "Engine: daemon, packages, LSP",
    "M3": "Bridge: governed AI",
    "M4": "Fleet: GUI and orchestration",
}
# PRD #1 §8: the daily-driver line is the end of M1.
MVP = (["M0.0", "M0", "M1"], "mj daily driver (M1)")
TEST_REF = re.compile(r"^(?P<file>[^:]+)::(?P<func>[A-Za-z_][A-Za-z0-9_]*)$")


def load() -> tuple[list[dict], dict]:
    index = json.loads((ROOT / "contract/sdd/requirements.json").read_text())
    trace = tomllib.loads((ROOT / "contract/trace.toml").read_text())
    return index["requirements"], trace


def in_scope(reqs: list[dict], trace: dict) -> list[dict]:
    excluded = trace.get("scope", {}).get("excluded_units", {})
    return [
        r
        for r in reqs
        if r.get("status") != "draft" and r["unit"] not in excluded
    ]


def check(reqs: list[dict], trace: dict) -> list[str]:
    problems = []
    known = {r["id"] for r in reqs}
    for section in ("verified", "attested"):
        for rid in trace.get(section, {}):
            if rid not in known:
                problems.append(f"{section}: {rid} is not in the requirement set")
    for rid, refs in trace.get("verified", {}).items():
        if not refs:
            problems.append(f"verified: {rid} names no test")
        for ref in refs:
            m = TEST_REF.match(ref)
            if not m:
                problems.append(f"verified: {rid}: {ref!r} is not FILE::function")
                continue
            path = ROOT / m["file"]
            if not path.is_file():
                problems.append(f"verified: {rid}: {m['file']} does not exist")
                continue
            if not re.search(rf"\bfn {m['func']}\b", path.read_text()):
                problems.append(f"verified: {rid}: no fn {m['func']} in {m['file']}")
    for rid, note in trace.get("attested", {}).items():
        if not re.match(r"^\d{4}-\d{2}-\d{2} ", str(note)):
            problems.append(f"attested: {rid}: the note must open with a YYYY-MM-DD date")
    both = set(trace.get("verified", {})) & set(trace.get("attested", {}))
    problems.extend(f"{rid} is both verified and attested" for rid in sorted(both))
    return problems


def bar(pct: float) -> str:
    if pct >= 100:
        cells = 20
    elif pct <= 0:
        cells = 0
    else:
        cells = min(19, max(1, round(pct / 5)))
    return "█" * cells + "░" * (20 - cells)


def row(label: str, done: int, total: int, desc: str) -> str:
    pct = 100.0 if total == 0 else 100.0 * done / total
    # Round to the nearest percent, but never show 100 short of done or 0
    # past nothing (the saturation rule §17.2 applies to the bar).
    shown = 100 if pct >= 100 else min(99, max(1, round(pct))) if pct > 0 else 0
    return f"{label + ':':<6}[{bar(pct)}]{shown:>4}%   {desc[:40]}"


def main(argv: list[str]) -> int:
    reqs, trace = load()
    if "--check" in argv:
        problems = check(reqs, trace)
        for p in problems:
            print(f"[ERROR] trace: {p}", file=sys.stderr)
        return 1 if problems else 0

    scoped = in_scope(reqs, trace)
    done_ids = set(trace.get("verified", {})) | set(trace.get("attested", {}))
    print("Project: Majestic — C1 Lodestar (mj)")
    print()
    for m in MILESTONES:
        ms = [r for r in scoped if r["milestone"] == m]
        done = sum(1 for r in ms if r["id"] in done_ids)
        print(row(m, done, len(ms), f"{NAMES[m]}"))
    mvp = [r for r in scoped if r["milestone"] in MVP[0]]
    mvp_done = sum(1 for r in mvp if r["id"] in done_ids)
    print(row("MVP", mvp_done, len(mvp), MVP[1]))
    all_done = sum(1 for r in scoped if r["id"] in done_ids)
    print(row("PRD", all_done, len(scoped), f"PRD #1 v1.75.0, {all_done}/{len(scoped)} reqs"))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
