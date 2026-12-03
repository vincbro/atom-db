#!/usr/bin/env python3
"""Move the upper half of the hash space to a second database under load, and check the writes.

One run: start the push system with an empty second database, run k6 at a fixed rate, start the
move a while into it, and when the load has ended look up every write the API acknowledged on the
database that owns its customer now. A write that is not there is lost. Rows of the moved range
still on the source are writes that reached it after the move.

    bench/move.py --runs 5

Results go to results/move/run-<n>/. A run with a lost write or a row left behind exits non-zero.
"""

import argparse
import json
import os
import socket
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import run as harness  # noqa: E402

COMPOSE = harness.COMPOSE + ["--profile", "move"]
SERVICES = ["router", "api-push"]
TARGET_URL = "postgres://atom:atom@localhost:55433/atom"
SPARE = "b=postgres://atom:atom@db-b:5432/atom"
ADMIN = ("127.0.0.1", 7100)
# the upper half of the hash space, which is the negative numbers of the signed column
FIRST, LAST = 1 << 63, (1 << 64) - 1
MOVED = "route_hash < 0"
TABLES = ("customers", "vehicles", "parking_sessions")


def query(service, sql):
    """The rows of `sql` on one database, as lists of strings."""
    out = harness.run(COMPOSE + ["exec", "-T", service, "psql", "-U", "atom", "-d", "atom", "-tAF", " ", "-c", sql])
    return [line.split() for line in out.splitlines() if line]


def start(args):
    """Fresh databases and a router that has never moved anything."""
    harness.run(COMPOSE + ["stop", *harness.API_SERVICES])
    harness.run(COMPOSE + ["up", "-d", "--wait", "db", "db-b"])
    for url, customers in ((harness.DATABASE_URL, args.customers), (TARGET_URL, 0)):
        harness.run([str(harness.SEED_BINARY), "seed", "--database-url", url, "--customers", str(customers)])
    # new containers and volumes, so the router starts again from version 1
    harness.run(COMPOSE + ["up", "-d", "--build", "--force-recreate", "--renew-anon-volumes", "--no-deps", *SERVICES])
    harness.wait_healthy([args.base_url])


def split():
    """Asks the router to move the range and returns its report."""
    with socket.create_connection(ADMIN, timeout=600) as connection:
        connection.sendall(f"split {FIRST} {LAST} 0 1\n".encode())
        reply = connection.makefile().readline().strip()
    status, _, rest = reply.partition(" ")
    if status != "ok":
        sys.exit(f"the move failed: {reply}")
    return {name: int(value) for name, value in (field.split("=") for field in rest.split())}


def acknowledged(path):
    """The (customer, session) of every write the API answered with success."""
    acks = []
    for line in path.read_text().splitlines():
        words = line.split()
        if len(words) == 3 and words[0] == "ack":
            acks.append((words[1], words[2]))
    return acks


def check(acks, moved):
    """How many acknowledged writes are missing from the database that owns them."""
    if not acks:
        sys.exit("k6 logged no acknowledged write")
    first = min(int(session) for _, session in acks)
    held = {service: {tuple(row) for row in query(service, f"SELECT customer_id, id FROM parking_sessions WHERE id >= {first}")}
            for service in ("db", "db-b")}
    return sum((customer, session) not in held["db-b" if customer in moved else "db"] for customer, session in acks)


def measure(args, directory):
    directory.mkdir(parents=True, exist_ok=True)
    start(args)
    moved = {row[0] for row in query("db", f"SELECT id FROM customers WHERE {MOVED}")}
    log = directory / "acks.log"
    # k6 appends, and the acks of an earlier run are not in these databases
    log.unlink(missing_ok=True)
    k6 = subprocess.Popen(
        ["k6", "run", "--quiet", f"--log-output=file={log}", "--log-format=raw", str(harness.ROOT / "bench" / "workload.js")],
        env={**os.environ, "RATE": str(args.rate), "BASE_URL": args.base_url, "CUSTOMERS": str(args.customers),
             "WARMUP": "5s", "DURATION": f"{args.duration}s", "ACKS": "1", "SUMMARY": str(directory / "k6.json")},
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        time.sleep(5 + args.move_after)
        report = split()
        moved_while_loaded = k6.poll() is None
    finally:
        k6.wait()
    acks = acknowledged(log)
    metrics = json.loads((directory / "k6.json").read_text())["metrics"]
    result = {
        **report,
        "rate": args.rate,
        "moved_while_loaded": moved_while_loaded,
        "acknowledged_writes": len(acks),
        "lost_writes": check(acks, moved),
        "left_on_source": sum(int(query("db", f"SELECT count(*) FROM {table} WHERE {MOVED}")[0][0]) for table in TABLES),
        "failed_requests": metrics["http_req_failed"]["values"]["passes"],
        "commit": harness.run(["git", "-C", str(harness.ROOT), "rev-parse", "HEAD"]).strip(),
        "dirty": harness.dirty(),
    }
    (directory / "result.json").write_text(json.dumps(result, indent=2) + "\n")
    print("  " + " ".join(f"{name}={value}" for name, value in result.items() if name != "commit"), flush=True)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--rate", type=int, default=500, help="requests per second, well under capacity")
    parser.add_argument("--runs", type=int, default=5)
    parser.add_argument("--duration", type=int, default=60, help="seconds of load after the warm-up")
    parser.add_argument("--move-after", type=int, default=10, help="seconds of load before the move starts")
    parser.add_argument("--customers", type=int, default=100_000)
    parser.add_argument("--base-url", default="http://127.0.0.1:3000")
    parser.add_argument("--results", type=Path, default=harness.ROOT / "results" / "move")
    parser.add_argument("--allow-dirty", action="store_true")
    args = parser.parse_args()
    if harness.dirty() and not args.allow_dirty:
        sys.exit("uncommitted changes: commit them, or pass --allow-dirty")
    if not harness.SEED_BINARY.exists():
        sys.exit("build the measured binaries first: just dist")
    os.environ["SPARE"] = SPARE
    failed = False
    for number in range(1, args.runs + 1):
        print(f"move rate {args.rate} run {number}/{args.runs}", flush=True)
        result = measure(args, args.results / f"run-{number}")
        failed |= bool(result["lost_writes"] or result["left_on_source"] or result["wrong_shard_writes"])
    if failed:
        sys.exit("a write was lost or reached the wrong database")


if __name__ == "__main__":
    main()
