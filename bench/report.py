#!/usr/bin/env python3
"""Summarise the raw runs under results/ and write the medians into results.yaml.

A run passes a rate when at least 99 percent of the requests that should have been made
succeeded (a failed request, or an arrival that k6 had no free VU for, counts as a failure)
and p95 is under 250 ms. The capacity of a system is the highest rate whose median over its
runs passes with every lower rate passing too: the first failing rate ends the search, so a lucky
median above the knee never counts. Only the measured phase counts; the warm-up is in the raw files and nowhere else.

    bench/report.py single                     # print the table
    bench/report.py single --load-rps 400      # also fill capacity and latency in results.yaml
    bench/report.py resources                  # the router's CPU and memory per instance count,
                                               # from results/resources, into results.yaml
    bench/report.py scaling                    # push capacity per number of databases,
                                               # from results/scaling, into results.yaml
    bench/report.py outage                     # success and recovery while the router is
                                               # down, from results/outage, into results.yaml
"""

import argparse
import json
import re
import statistics
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
YAML = ROOT / "writeups" / "essay" / "data" / "results.yaml"
MIN_SUCCESS = 0.99
MAX_P95_MS = 250.0


def read_run(directory):
    meta = json.loads((directory / "meta.json").read_text())
    metrics = json.loads((directory / "k6.json").read_text())["metrics"]
    duration = metrics["http_req_duration{phase:measure}"]["values"]
    failed = metrics["http_req_failed{phase:measure}"]["values"]
    requests = metrics["http_reqs{phase:measure}"]["values"]["count"]
    dropped = metrics.get("dropped_iterations{phase:measure}", {"values": {"count": 0}})["values"]["count"]
    wanted = requests + dropped
    # `passes` of a Rate counts the true samples, and for http_req_failed true is a failure.
    success = (requests - failed["passes"]) / wanted if wanted else 0.0
    return {
        "success": success, "dropped": dropped, "requests": requests,
        "p50": duration["med"], "p95": duration["p(95)"], "p99": duration["p(99)"],
        "meta": meta, "resources": resources(directory / "samples.csv", meta["warmup_s"]),
    }


def resources(path, warmup):
    """Mean CPU (percent of one core, so up to 200 for 2 CPUs) and peak memory in MB per container over the measured phase."""
    if not path.exists():
        return {}
    cpu, mem, connections = defaultdict(list), defaultdict(list), []
    for line in path.read_text().splitlines()[1:]:
        t, name, c, m, _rx, _tx, conns = line.split(",")
        if float(t) < warmup:
            continue
        cpu[name].append(float(c))
        mem[name].append(float(m))
        connections.append(int(conns))
    return {name: {"cpu": statistics.mean(cpu[name]), "mem": max(mem[name])} for name in cpu} | {
        "connections": max(connections, default=0)
    }


def median(runs, key):
    return statistics.median(run[key] for run in runs)


def passes(runs):
    return median(runs, "success") >= MIN_SUCCESS and median(runs, "p95") < MAX_P95_MS


def set_value(text, section, pattern, replacement):
    """Replace `pattern` once inside the top-level `section:` block, keeping the comments."""
    block = re.search(rf"^{section}:.*?(?=^\S|\Z)", text, re.S | re.M)
    if not block:
        sys.exit(f"results.yaml has no section {section}")
    new, count = re.subn(pattern, replacement, block.group(0), count=1, flags=re.M)
    if count != 1:
        sys.exit(f"results.yaml: no match for {pattern!r} in {section}")
    return text[: block.start()] + new + text[block.end():]


def router_resources(results):
    """Fill router_resources from results/resources/instances-<n>/<system>/rate-*/run-*."""
    text = YAML.read_text()
    found = 0
    print(f"{'instances':>9} {'system':>6} {'runs':>4} {'cpu %':>7} {'mem MB':>7}")
    for level in sorted((results / "resources").glob("instances-*"), key=lambda p: int(p.name[10:])):
        instances = int(level.name[10:])
        for system in ("push", "pull"):
            runs = [read_run(d) for d in sorted(level.glob(f"{system}/rate-*/run-*")) if (d / "k6.json").exists()]
            if not runs:
                continue
            found += 1
            router = [run["resources"]["atom-router-1"] for run in runs]
            cpu = statistics.median(sample["cpu"] for sample in router)
            mem = statistics.median(sample["mem"] for sample in router)
            print(f"{instances:>9} {system:>6} {len(runs):>4} {cpu:>7.1f} {mem:>7.1f}")
            for field, value in (("cpu", cpu), ("mem", mem)):
                text = set_value(text, "router_resources",
                                 rf"(instances: {instances},.*?{system}_{field}: )(?:null|[\d.]+)", rf"\g<1>{value:.1f}")
    if not found:
        sys.exit(f"no runs under {results / 'resources'}")
    YAML.write_text(text)
    print(f"wrote {YAML.relative_to(ROOT)}")


def capacity_of(levels):
    """The highest rate that passes with every lower one passing too, or None."""
    capacity = None
    for rate, runs in levels.items():
        if not passes(runs):
            break
        capacity = rate
    return capacity


def read_levels(directory):
    """The runs under rate-<n>/run-<m>, by rate."""
    levels = {}
    for rate_dir in sorted(directory.glob("rate-*"), key=lambda p: int(p.name[5:])):
        runs = [read_run(d) for d in sorted(rate_dir.glob("run-*")) if (d / "k6.json").exists()]
        if runs:
            levels[int(rate_dir.name[5:])] = runs
    return levels


def scaling(results):
    """Fill scaling from results/scaling/shards-<n>/push."""
    text = YAML.read_text()
    found = 0
    for directory in sorted((results / "scaling").glob("shards-*"), key=lambda p: int(p.name[7:])):
        shards = int(directory.name[7:])
        levels = read_levels(directory / "push")
        capacity = capacity_of(levels)
        highest = max(levels, default=None)
        print(f"{shards} shards: capacity {capacity} of rates up to {highest}")
        # a capacity at the highest rate tried is only a lower bound, so it is not written
        if capacity is None or capacity == highest:
            print("  not written: run rates until one fails")
            continue
        found += 1
        text = set_value(text, "scaling", rf"(shards: {shards}, qps: )(?:null|\d+)", rf"\g<1>{capacity}")
    if not found:
        sys.exit(f"nothing to write from {results / 'scaling'}")
    YAML.write_text(text)
    print(f"wrote {YAML.relative_to(ROOT)}")


def outage(results):
    """Fill the outage figures from results/outage/<variant>-ttl<ms>/run-<n>/result.json."""
    runs = defaultdict(list)
    for path in (results / "outage").glob("*/run-*/result.json"):
        result = json.loads(path.read_text())
        runs[(result["variant"], result["ttl_ms"] // 1000)].append(result)
    if not runs:
        sys.exit(f"no runs under {results / 'outage'}")
    text = YAML.read_text()
    for (variant, seconds), found in sorted(runs.items()):
        share = 100 * statistics.median(run["success_during_outage"] for run in found)
        recovered = [run["recovery_s"] for run in found if run["recovery_s"] is not None]
        recovery = f"{statistics.median(recovered):.1f}" if recovered else "null"
        print(f"{variant} ttl {seconds} s: {len(found)} runs, success {share:.1f} %, recovery {recovery} s")
        if variant == "push-strict":
            text = set_value(text, "ttl", rf"(seconds: {seconds},.*outage_success: )(?:null|[\d.]+)",
                             rf"\g<1>{share:.1f}")
        # the three variants are compared at one lease length
        if seconds == 5:
            text = set_value(text, "outage", rf"^  {variant}: \{{.*\}}",
                             f"  {variant}: {{ success: {share:.1f}, recovery_s: {recovery} }}")
    YAML.write_text(text)
    print(f"wrote {YAML.relative_to(ROOT)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("system")
    parser.add_argument("--load-rps", type=int, help="the rate whose latency goes into results.yaml")
    parser.add_argument("--results", type=Path, default=ROOT / "results")
    args = parser.parse_args()
    if args.system == "resources":
        router_resources(args.results)
        return
    if args.system == "outage":
        outage(args.results)
        return
    if args.system == "scaling":
        scaling(args.results)
        return

    levels = read_levels(args.results / args.system)
    if not levels:
        sys.exit(f"no runs under {args.results / args.system}")

    print(f"{'rate':>6} {'runs':>4} {'success':>8} {'p50':>7} {'p95':>7} {'p99':>7} {'dropped':>8}  pass")
    for rate, runs in levels.items():
        print(f"{rate:>6} {len(runs):>4} {median(runs, 'success'):>8.2%} {median(runs, 'p50'):>7.1f} "
              f"{median(runs, 'p95'):>7.1f} {median(runs, 'p99'):>7.1f} {median(runs, 'dropped'):>8.0f}  "
              f"{'yes' if passes(runs) else 'no'}")
    capacity = capacity_of(levels)
    print(f"\ncapacity: {capacity if capacity is not None else 'below the lowest rate tried'} requests/s")
    if args.load_rps is None:
        return

    if args.load_rps not in levels:
        sys.exit(f"no runs at {args.load_rps} requests/s")
    latency = levels[args.load_rps]
    meta = latency[0]["meta"]
    text = YAML.read_text()
    if capacity is not None:
        text = set_value(text, "capacity", rf"^  {args.system}: (?:null|\d+)", f"  {args.system}: {capacity}")
    text = set_value(text, "latency", r"^  load_rps: .*", f"  load_rps: {args.load_rps}")
    text = set_value(
        text, "latency", rf"^  {args.system}: \{{.*\}}",
        f"  {args.system}: {{ p50: {median(latency, 'p50'):.1f}, p95: {median(latency, 'p95'):.1f}, p99: {median(latency, 'p99'):.1f} }}",
    )
    text = set_value(text, "environment", r"^  postgres_version: .*", f"  postgres_version: \"{re.search(r'PostgreSQL\) (\d+(?:\.\d+)*)', meta['postgres']).group(1)}\"")
    text = set_value(text, "environment", r"^  k6_version: .*", f"  k6_version: \"{meta['k6'].split()[1].lstrip('v')}\"")
    YAML.write_text(text)
    print(f"wrote {YAML.relative_to(ROOT)}")


if __name__ == "__main__":
    main()
