#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Linux local CPU comparison. Reports no model payloads or absolute target paths."""
import hashlib
import json
import statistics as stats
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
OUT = ROOT / "build" / "reference" / "latency"


def sample(binary, path):
    lines = subprocess.check_output([OUT / binary, path], text=True, timeout=100).splitlines()
    rows = [list(map(int, line.split())) for line in lines]
    if len(rows) != 132 or any(len(r) != 7 or i != r[0] or min(r[4:]) <= 0 for i, r in enumerate(rows)):
        raise ValueError(f"invalid observation from {binary}")
    return rows


def signature(rows):
    return [(*r[:4],r[-1]) for r in rows]


def durations(rows):
    def collect(ns):
        us = sorted(n / 1000 for n in ns)
        return {"mean_us": stats.mean(us), "median_us": stats.median(us), "p95_us": us[113]}
    return {"progress":collect(r[4] for r in rows),
            "prepare":collect(r[5] for r in rows),
            "combined":collect(r[4]+r[5] for r in rows)}


def compare(path):
    with path.open("rb") as file:
        key = hashlib.file_digest(file, "sha256").hexdigest()
    result = {"name":path.name, "sha256":key, "rounds":[], "same_trace":True}
    expected = None
    for s in ("legacy","rust","rust","legacy","rust","legacy","legacy","rust"):
        rows = sample(s, path)
        trace = signature(rows)
        if expected is None:
            expected = trace
            result["vertices_range"] = [min(r[-1] for r in rows), max(r[-1] for r in rows)]
            result["distinct_frames"] = len({r[3] for r in rows})
        diff = [i for i,(l,r) in enumerate(zip(expected,trace)) if l != r]
        if diff:
            result["same_trace"] = False
            result["first_mismatch"] = diff[0]
            break
        result["rounds"].append({"implementation":s, **durations(rows[12:])})
    if result["same_trace"]:
        result["median_mean_us"] = {
            s:{phase:stats.median(item[phase]["mean_us"] for item in result["rounds"] if item["implementation"]==s)
               for phase in ("progress","prepare","combined")} for s in ("legacy","rust")
        }
    return result


def main():
    if not sys.argv[1:]:
        raise SystemExit("Supply one or more local PSB models.")
    items = []
    for arg in sys.argv[1:]:
        item = compare(Path(arg))
        print(item["name"],item["same_trace"],item.get("median_mean_us",item.get("first_mismatch")),flush=True)
        items.append(item)
    result = {"platform":"Linux x86_64","timer":"thread CPU","viewport":[1920,1080],
              "conditions":"Same seed. Idle timeline when available, scripted mouth and head parameters. No graphics calls. 12 warm, 120 measured per run.",
              "qualification":"Count and rolling position fingerprints match, separate vertex comparison required for full equality.",
              "models":items}
    (OUT/"summary.json").write_text(json.dumps(result,ensure_ascii=False,indent=2,allow_nan=False)+"\n",encoding="utf8")
    return int(not all(item["same_trace"] for item in items))


if __name__=="__main__":
    raise SystemExit(main())
