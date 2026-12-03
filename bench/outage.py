#!/usr/bin/env python3
"""Kill the router under load and record how many requests still succeed.

One run: start the system, run k6 at a fixed rate for `before + outage + after` seconds, stop the
router container after `before` seconds and start it again `outage` seconds later. k6's raw points
are kept (gzipped) and reduced to a success share per second, the share during the outage and the
recovery time: seconds from the router's restart until a second again succeeds at 99 percent.

    bench/outage.py push-strict --ttl-ms 5000 --outage 60
    bench/outage.py push-soft   --ttl-ms 5000
    bench/outage.py pull

Results go to results/outage/<variant>-ttl<ttl_ms>/run-<n>/.
"""

import argparse
import gzip
import json
import os
import subprocess
import sys
import threading
import time
from collections import defaultdict
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run as harness  # noqa: E402

VARIANTS = {
    "pull": ("pull", {}),
    "push-strict": ("push", {"LEASE": "strict"}),
    "push-soft": ("push", {"LEASE": "soft"}),
}
RECOVERED = 0.99


def now():
    return datetime.now(timezone.utc)


def parse_time(text):
    return datetime.fromisoformat(text)


def reduce(points_path, stopped, started):
    """Success share per second (index = seconds from the first request) from k6's points."""
    total = defaultdict(int)
    good = defaultdict(int)
    first = None
    with gzip.open(points_path, "rt") as file:
        for line in file:
            if '"http_reqs"' not in line:
                continue
            point = json.loads(line)
            if point.get("type") != "Point" or point["metric"] != "http_reqs":
                continue
            when = parse_time(point["data"]["time"])
            first = first or when
            second = int((when - first).total_seconds())
            total[second] += 1
            good[second] += point["data"]["tags"].get("status") == "200"
    if first is None:
        sys.exit("k6 recorded no requests")
    shares = {second: good[second] / total[second] for second in sorted(total)}
    down = (stopped - first).total_seconds()
    up = (started - first).total_seconds()
    # every whole second while it is down: the lease serves in the first ones, which count
    outage = [share for second, share in shares.items() if down <= second and second + 1 <= up]
    after = [second for second, share in shares.items() if second >= up and share >= RECOVERED]
    return {
        "router_down_at_s": round(down, 1),
        "router_up_at_s": round(up, 1),
        "success_during_outage": sum(outage) / len(outage) if outage else None,
        "recovery_s": round(after[0] - up, 1) if after else None,
        "per_second": shares,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("variant", choices=sorted(VARIANTS))
    parser.add_argument("--ttl-ms", type=int, default=5000)
    parser.add_argument("--outage", type=int, default=60, help="seconds the router is down (outage_seconds)")
    parser.add_argument("--before", type=int, default=30, help="seconds of load before the router stops")
    parser.add_argument("--after", type=int, default=60, help="seconds of load after it starts again")
    parser.add_argument("--rate", type=int, default=500, help="requests per second, well under capacity")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--customers", type=int, default=100_000)
    parser.add_argument("--base-url", default="http://127.0.0.1:3000")
    parser.add_argument("--results", type=Path, default=harness.ROOT / "results" / "outage")
    parser.add_argument("--allow-dirty", action="store_true")
    args = parser.parse_args()
    if harness.dirty() and not args.allow_dirty:
        sys.exit("uncommitted changes: commit them, or pass --allow-dirty")
    system, extra = VARIANTS[args.variant]
    args.system = system
    os.environ.update({"TTL_MS": str(args.ttl_ms), **extra})
    services = harness.SERVICES[system]
    stray = [service for service in harness.API_SERVICES if service not in services]
    harness.run(harness.COMPOSE + ["stop", *stray])
    for number in range(1, args.runs + 1):
        directory = args.results / f"{args.variant}-ttl{args.ttl_ms}" / f"run-{number}"
        directory.mkdir(parents=True, exist_ok=True)
        print(f"{args.variant} ttl {args.ttl_ms} ms run {number}/{args.runs}", flush=True)
        # recreate, so the new ttl and policy apply and the router starts at a known state
        harness.run(harness.COMPOSE + ["up", "-d", "--build", "--force-recreate", *services])
        harness.wait_healthy([args.base_url])
        harness.run([str(harness.SEED_BINARY), "seed", "--database-url", harness.DATABASE_URL,
                     "--customers", str(args.customers)])
        harness.run(harness.COMPOSE + ["restart", *[s for s in services if s != "db"]])
        harness.wait_healthy([args.base_url])
        events = {}

        def cut():
            time.sleep(args.before)
            harness.run(harness.COMPOSE + ["stop", "router"])
            events["stopped"] = now()
            time.sleep(args.outage)
            # noted first: the router already serves before the command returns
            events["started"] = now()
            harness.run(harness.COMPOSE + ["start", "router"])

        thread = threading.Thread(target=cut)
        thread.start()
        points = directory / "points.json.gz"
        total = args.before + args.outage + args.after
        process = subprocess.run(
            ["k6", "run", "--quiet", "--out", f"json={points}", str(harness.ROOT / "bench" / "workload.js")],
            env={**os.environ, "RATE": str(args.rate), "BASE_URL": args.base_url,
                 "CUSTOMERS": str(args.customers), "WARMUP": "5s", "DURATION": f"{total}s",
                 "SUMMARY": str(directory / "k6.json")},
            text=True, capture_output=True)
        thread.join()
        (directory / "k6.log").write_text(process.stdout + process.stderr)
        result = reduce(points, events["stopped"], events["started"])
        result.update({"variant": args.variant, "ttl_ms": args.ttl_ms, "rate": args.rate,
                       "outage_s": args.outage, "commit": harness.run(["git", "-C", str(harness.ROOT), "rev-parse", "HEAD"]).strip(),
                       "dirty": harness.dirty()})
        (directory / "result.json").write_text(json.dumps(result, indent=2) + "\n")
        print(f"  during the outage {result['success_during_outage']}, recovery {result['recovery_s']} s", flush=True)


if __name__ == "__main__":
    main()
