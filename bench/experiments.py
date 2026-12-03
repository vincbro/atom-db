#!/usr/bin/env python3
"""The two experiments that need no database: propagation, and a client that is cut off.

    bench/experiments.py propagation    # time until every client has acked, at 4, 16 and 64
    bench/experiments.py disconnect     # strict and soft, at each lease length

Each keeps its raw lines under results/<name>/ with the commit, and writes the figures into
results.yaml. Run `just dist` first. Both run in one process over loopback.
"""

import argparse
import csv
import io
import json
import statistics
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import report  # noqa: E402
import run as harness  # noqa: E402

DIST = harness.ROOT / "target" / "dist"
INSTANCES = (4, 16, 64)
LEASES_S = (1, 5, 15)
POLICIES = ("strict", "soft")


def keep(directory, name, text, command):
    directory.mkdir(parents=True, exist_ok=True)
    (directory / f"{name}.csv").write_text(text)
    (directory / f"{name}.json").write_text(json.dumps({
        "command": command, "dirty": harness.dirty(),
        "commit": harness.run(["git", "-C", str(harness.ROOT), "rev-parse", "HEAD"]).strip(),
    }, indent=2) + "\n")
    return list(csv.DictReader(io.StringIO(text)))


def percentile(values, share):
    """The smallest value that at least `share` of the values are at or below."""
    ordered = sorted(values)
    return ordered[max(0, -(-len(ordered) * share // 100) - 1)]


def propagation(args, text):
    for instances in INSTANCES:
        command = [str(DIST / "atom-propagation"), "--instances", str(instances), "--runs", "300"]
        rows = keep(args.results / "propagation", f"instances-{instances}", harness.run(command), command[1:])
        took = [int(row["propagation_us"]) / 1000 for row in rows]
        figures = f"p50: {statistics.median(took):.2f}, p95: {percentile(took, 95):.2f}, max: {max(took):.2f}"
        print(f"{instances} instances, ms: {figures}")
        text = report.set_value(text, "propagation", rf"instances: {instances}, p50: [^}}]*",
                                f"instances: {instances}, {figures} ")
    return text


def disconnect(args, text):
    totals = {policy: [] for policy in POLICIES}
    for seconds in LEASES_S:
        for policy in POLICIES:
            command = [str(DIST / "atom-disconnect"), "--policy", policy, "--ttl-ms", str(seconds * 1000), "--runs", "5"]
            rows = keep(args.results / "disconnect", f"{policy}-ttl{seconds}", harness.run(command), command[1:])
            totals[policy] += rows
            if policy == "strict":
                longest = max(int(row["wait_ms"]) for row in rows) / 1000
                print(f"lease {seconds} s: longest wait {longest:.1f} s")
                text = report.set_value(text, "ttl", rf"(seconds: {seconds}, wait_s: )(?:null|[\d.]+)",
                                        rf"\g<1>{longest:.1f}")
    for policy, rows in totals.items():
        summed = {name: sum(int(row[name]) for row in rows)
                  for name in ("reads_after_switch", "stale_reads", "stale_writes", "lost_writes", "refused_writes")}
        figures = ", ".join(f"{name}: {value}" for name, value in summed.items())
        print(f"{policy}: {figures}")
        text = report.set_value(text, "disconnect", rf"^  {policy}: \{{.*\}}",
                                f"  {policy}: {{ runs: {len(rows)}, {figures} }}")
    return text


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("experiment", choices=("propagation", "disconnect"))
    parser.add_argument("--results", type=Path, default=harness.ROOT / "results")
    parser.add_argument("--yaml", type=Path, default=report.YAML)
    parser.add_argument("--allow-dirty", action="store_true")
    args = parser.parse_args()
    if harness.dirty() and not args.allow_dirty:
        sys.exit("uncommitted changes: commit them, or pass --allow-dirty")
    fill = {"propagation": propagation, "disconnect": disconnect}[args.experiment]
    args.yaml.write_text(fill(args, args.yaml.read_text()))
    print(f"wrote {args.yaml}")


if __name__ == "__main__":
    main()
