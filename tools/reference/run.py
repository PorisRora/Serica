# SPDX-License-Identifier: GPL-3.0-or-later
"""Run the two local implementations on exactly the same model, one pair at a time."""
from __future__ import annotations

import argparse
from collections import Counter
from datetime import datetime, timezone
import hashlib
import json
import math
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
BUILD = ROOT / "build" / "reference"
ORACLE = BUILD / "serica-oracle"
PROBE = ROOT / "build" / "target" / "release" / "examples" / "serica_diff"
CORE = {
    "state_wire", "state_values", "status", "playing", "transform", "pose", "logical", "points",
    "topology", "material", "xy", "uv", "vertex_colors", "filters", "coverage",
}
PIXELS = {"rgba", "red", "green", "blue", "alpha", "visible_pixels"}
KEY_FRAMES = {0, 3, 5, 8, 13, 16, 17, 18, 20}
HEADER = "model\tframe\tstage\twidth\theight\tfield\tcount\tchanged\tmissing\tmax_abs\tindex\tlegacy\trust\n"


def sha256(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for block in iter(lambda: f.read(1024 * 1024), b""):
            h.update(block)
    return h.hexdigest()


def models(paths: list[Path], first: str, omit: set[str]) -> list[Path]:
    files = {}
    for item in paths:
        if item.is_symlink():
            raise ValueError("symbolic link rejected")
        if item.is_dir():
            candidates = [p for p in item.iterdir() if p.suffix.lower() in {".psb", ".mdf"}
                          and p.name.casefold() not in omit and not p.is_symlink()]
        else:
            candidates = [item]
        for candidate in candidates:
            if not candidate.is_file():
                raise ValueError("expected a model file or a flat directory")
            path = candidate.resolve(strict=True)
            files[path] = path
    return sorted(files, key=lambda p: (p.stem.casefold() != first.casefold(), p.name.casefold(), str(p)))


def collect(output: str, config: argparse.Namespace, name: str) -> tuple[list[dict], list[str]]:
    by_frame: dict[int, set[str]] = {}
    stages: dict[int, str] = {}
    rows = []
    for line in output.splitlines():
        parts = line.split("\t")
        if len(parts) != 12:
            raise ValueError("unexpected probe record")
        frame, stage, width, height, field, count, changed, missing, peak, loc, old, new = parts
        i, w, h = int(frame), int(width), int(height)
        if not (0 <= i < config.frames and 1 <= w <= 4096 and 1 <= h <= 4096):
            raise ValueError("invalid frame header")
        if not re.fullmatch(r"[a-z_]+", stage) or stages.setdefault(i, stage) != stage:
            raise ValueError("inconsistent frame stage")
        fields = by_frame.setdefault(i, set())
        if field in fields or field not in CORE | PIXELS:
            raise ValueError("duplicate or unknown comparison field")
        fields.add(field)
        n, d, m, at = int(count), int(changed), int(missing), int(loc)
        high, a, b = float(peak), float(old), float(new)
        if not all(map(math.isfinite, (high, a, b))) or high < 0 or min(n, d, m) < 0 or d+m > n:
            raise ValueError("invalid comparison statistics")
        if field == "rgba" and n != w*h:
            raise ValueError("incomplete raster")
        rows.append(dict(model=name, frame=i, stage=stage, width=w, height=h, field=field, count=n,
                         changed=d, missing=m, max_abs=high, index=at, legacy=a, rust=b, raw=line))
    failures = []
    for i in range(config.frames):
        expected = set(CORE)
        if config.pixels == "all" or (config.pixels == "key" and i in KEY_FRAMES):
            expected.update(PIXELS)
        if by_frame.get(i) != expected:
            failures.append(f"incomplete frame {i}")
    return rows, failures


def merge(summary: dict, row: dict) -> None:
    slot = summary.setdefault(row["field"], dict(count=0, changed=0, missing=0, max_abs=0.0, rows=0, different=0))
    slot["rows"] += 1
    for key in ("count", "changed", "missing"):
        slot[key] += row[key]
    if row["changed"] or row["missing"]:
        slot["different"] += 1
        if "peak" not in slot or row["max_abs"] > slot["max_abs"]:
            slot["max_abs"] = row["max_abs"]
            slot["peak"] = {key: row[key] for key in ("model", "frame", "stage", "index", "legacy", "rust")}
            i = row["index"]
            if i >= 0 and row["field"] in PIXELS - {"visible_pixels"}:
                slot["peak"]["pixel_xy"] = [i % row["width"], i // row["width"]]
            elif i >= 0 and row["field"] in {"xy", "uv"}:
                slot["peak"]["vertex"] = i // 2
                slot["peak"]["component"] = row["field"][i % 2]


def probe(model: Path, config: argparse.Namespace) -> tuple[int, str, str]:
    args = [str(PROBE), str(ORACLE), str(model), str(config.frames), config.pixels, str(config.width), str(config.height)]
    with subprocess.Popen(args, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          text=True, encoding="utf-8", errors="replace", start_new_session=True) as proc:
        try:
            stdout, stderr = proc.communicate(timeout=config.timeout)
        except (subprocess.TimeoutExpired, KeyboardInterrupt) as exc:
            try:
                os.killpg(proc.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            stdout, stderr = proc.communicate()
            if isinstance(exc, KeyboardInterrupt):
                raise
            return 124, stdout, "per-model timeout"
        return proc.returncode, stdout, stderr[-1200:].replace(str(model), model.name).replace(str(ROOT), "$PROJECT")


def main() -> int:
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("inputs", nargs="+", type=Path, help="model files or flat model directories")
    cli.add_argument("--pixels", choices=("all", "key", "none"), default="all")
    cli.add_argument("--frames", type=int, default=21, help="prefix of 1..21 scenario frames")
    cli.add_argument("--first", default="", help="model stem to process first")
    cli.add_argument("--exclude", action="append", default=["dummy.psb"], help="filename ignored in directory scans")
    cli.add_argument("--limit", type=int, help="number of models after sorting")
    cli.add_argument("--expect", type=int, help="required input model count before --limit")
    cli.add_argument("--width", type=int, default=640)
    cli.add_argument("--height", type=int, default=480)
    cli.add_argument("--timeout", type=int, default=240, help="deadline in seconds per model pair")
    cli.add_argument("--name", help="new directory name under build/reference, generated if omitted")
    cli.add_argument("--fail-fast", action="store_true")
    args = cli.parse_args()
    if not 1 <= args.frames <= 21 or not 1 <= args.width <= 4096 or not 1 <= args.height <= 4096:
        cli.error("expected 1..21 frames and dimensions within 1..4096")
    if args.timeout <= 0 or (args.limit is not None and args.limit <= 0):
        cli.error("timeout and limit must be positive")
    if not ORACLE.is_file() or not PROBE.is_file():
        cli.error("build both executables with tools/reference/compare.sh first")
    paths = models(args.inputs, args.first, {p.casefold() for p in args.exclude})
    if not paths or (args.expect is not None and len(paths) != args.expect):
        cli.error(f"found {len(paths)} input models, expected {args.expect or 'at least one'}")
    paths = paths[:args.limit]
    tag = args.name or datetime.now(timezone.utc).strftime("run-%Y%m%dT%H%M%S-%fZ")
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,95}",tag) or tag == "legacy":
        cli.error("invalid run name")
    output = BUILD / tag
    output.mkdir(exist_ok=False)
    print(f"report {output}", flush=True)
    details = output / "frames.tsv"
    report = dict(format=1, frames=args.frames, pixels=args.pixels, initial_viewport=[args.width,args.height],
                  total=len(paths), scenarios={}, fields={}, models=[], binaries=dict(oracle=sha256(ORACLE),rust=sha256(PROBE)),
                  sources={p.name:sha256(p) for p in [Path(__file__),Path(__file__).with_name("oracle.cpp"),
                           Path(__file__).with_name("metrics.rs"),ROOT/"examples"/"serica_diff.rs"]})
    started = time.monotonic()
    counts = Counter()
    with details.open("x",encoding="utf-8",newline="") as records:
        records.write(HEADER)
        for idx,path in enumerate(paths):
            token = f"m{idx:04d}"
            item = dict(id=token,file=path.name,fields={},errors=[])
            begin = time.monotonic()
            rows = []
            try:
                item["sha256"] = sha256(path)
                code, stdout, stderr = probe(path,args)
                item["exit"] = code
                rows, errors = collect(stdout,args,token)
                if code not in (0,2):
                    item["errors"].append(stderr.strip() or f"probe exit {code}")
                item["errors"].extend(errors)
                differs = any(r["changed"] or r["missing"] for r in rows)
                if (code == 2) != differs and code in (0,2):
                    item["errors"].append("exit status disagrees with frame results")
            except (OSError,ValueError) as exc:
                item["errors"].append(str(exc).replace(str(path),path.name))
            for row in rows:
                records.write(token+"\t"+row["raw"]+"\n")
                merge(item["fields"],row)
                merge(report["fields"],row)
                if row["field"] == "status":
                    key = row["stage"]
                    report["scenarios"][key] = report["scenarios"].get(key,0)+1
            records.flush()
            visible = [r for r in rows if r["field"] == "visible_pixels"]
            if visible:
                item["visible_frames"] = {side:sum(r[side] > 0 for r in visible) for side in ("legacy","rust")}
            item["status"] = "failed" if item["errors"] else (
                "different" if any(d["different"] for d in item["fields"].values()) else "exact")
            counts[item["status"]] += 1
            item["seconds"] = round(time.monotonic()-begin,3)
            report["models"].append(item)
            print(f"{idx+1}/{len(paths)} {path.name} {item['status']} {item['seconds']}s",flush=True)
            if item["errors"]:
                print(item["errors"][0], file=sys.stderr,flush=True)
            if args.fail_fast and item["status"] != "exact":
                break
    report["counts"] = {state:counts[state] for state in ("exact","different","failed")}
    report["counts"]["not_run"] = len(paths)-len(report["models"])
    report["elapsed_seconds"] = round(time.monotonic()-started,3)
    (output/"summary.json").write_text(json.dumps(report,indent=2,ensure_ascii=False,allow_nan=False)+"\n",encoding="utf-8")
    print(json.dumps(report["counts"]),flush=True)
    return 1 if counts["failed"] else 2 if counts["different"] else 0


if __name__ == "__main__":
    raise SystemExit(main())
