#!/usr/bin/env python3
"""Run the k6 workload at stepped rates and keep every raw result.

For each rate and each run: reset the data (the seed is deterministic, so every run starts
from the same rows), restart the API, run bench/workload.js while sampling CPU, memory,
network and database connections per container, and write it all to
results/<system>/rate-<rate>/run-<n>/. Nothing is summarised here; bench/report.py does that.

The runs must be repeatable from the commit recorded in meta.json, so a tree with uncommitted
changes outside results/ is refused unless --allow-dirty is given (and then meta.json says so).

--instances N runs N copies of the push or pull API, with the database pool split between
them so the database sees the same number of connections. Give each N its own --results
directory, since the paths below it only name the system and the rate.

API_CPUS and ROUTER_CPUS in the environment change the CPU limit of the push and pull API and
of the router (2 each when unset), and meta.json records them. --pool-per-instance gives every
instance the whole pool in place of a share, for runs where databases grow with instances.

--shards N splits the rows over N databases by hash range, each database with the same
limits and its own pool in the API. Give each N its own --results directory too.

CPU in samples.csv is docker's percentage of one core: a container limited to 2 CPUs peaks at 200.

    bench/run.py single --rates 200,400,800 --runs 5
"""

import argparse
import json
import os
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
COMPOSE = ["docker", "compose", "-f", str(ROOT / "infra" / "docker-compose.yml"),
           "--profile", "push", "--profile", "pull", "--profile", "scale"]
# What each system runs. Only these services are started, so the others never answer on port 3000.
SERVICES = {
    "single": ["db", "api"],
    "push": ["db", "router", "api-push"],
    "pull": ["db", "router", "api-pull"],
}
API_SERVICES = ["api", "api-push", "api-pull", "router"]
DATABASE_URL = "postgres://atom:atom@localhost:55432/atom"
SEED_BINARY = ROOT / "target" / "dist" / "atom-api"
API_PORT = 3000
# the database containers in shard order, and the port each is published on
SHARDS = (("db", 55432), ("db-b", 55433), ("db-c", 55434), ("db-d", 55435))
# connections to the database from all API instances together
POOL_CONNECTIONS = 32
SAMPLE_FIELDS = ("t_s", "container", "cpu_percent", "mem_mb", "net_rx_mb", "net_tx_mb", "connections")


def run(command, **kwargs):
    return subprocess.run(command, check=True, text=True, capture_output=True, **kwargs).stdout


def dirty():
    """True when anything differs from HEAD but the raw results and the writeups, which the
    runs fill in and which no measured code reads."""
    return bool(run(["git", "-C", str(ROOT), "status", "--porcelain", "--", ".", ":!results", ":!writeups"]).strip())


def megabytes(text):
    """'12.5MiB', '1.2kB' or '3GB' as megabytes."""
    text = text.strip()
    units = {"B": 1e-6, "kB": 1e-3, "KiB": 1.024e-3, "MB": 1.0, "MiB": 1.048576, "GB": 1e3, "GiB": 1073.741824}
    for unit in sorted(units, key=len, reverse=True):
        if text.endswith(unit):
            return float(text[: -len(unit)]) * units[unit]
    raise ValueError(f"unknown size {text!r}")


class Sampler(threading.Thread):
    """Samples every container of the compose project until stopped."""

    def __init__(self, started):
        super().__init__(daemon=True)
        self.started = started
        self.stop = threading.Event()
        self.rows = []
        self.names = run(COMPOSE + ["ps", "--format", "{{.Name}}"]).split()

    def connections(self):
        out = run(COMPOSE + ["exec", "-T", "db", "psql", "-U", "atom", "-d", "atom", "-tAc",
                             "SELECT count(*) FROM pg_stat_activity WHERE datname = 'atom'"])
        return int(out.strip())

    def run(self):
        # One sample takes about two seconds (docker stats), and the sampler starts a moment
        # before k6 does, so the warm-up cutoff in report.py is off by about a second.
        while not self.stop.is_set():
            out = run(["docker", "stats", "--no-stream", "--format", "{{json .}}", *self.names])
            now = time.monotonic() - self.started
            connections = self.connections()
            for line in out.splitlines():
                stat = json.loads(line)
                used = stat["MemUsage"].split("/")[0]
                rx, tx = stat["NetIO"].split("/")
                self.rows.append((round(now, 1), stat["Name"], float(stat["CPUPerc"].rstrip("%")),
                                  round(megabytes(used), 1), round(megabytes(rx), 3),
                                  round(megabytes(tx), 3), connections))

    def write(self, path):
        with open(path, "w") as file:
            file.write(",".join(SAMPLE_FIELDS) + "\n")
            for row in self.rows:
                file.write(",".join(str(value) for value in row) + "\n")


def api_urls(args):
    """The base URL of every API instance."""
    if args.instances == 1:
        return [args.base_url]
    service = SERVICES[args.system][-1]
    deadline = time.monotonic() + 60
    while time.monotonic() < deadline:
        # An instance that started before the router exits and is restarted; while it is
        # down, compose prints ":0" or fails.
        addresses = [subprocess.run(COMPOSE + ["port", "--index", str(index), service, str(API_PORT)],
                                    text=True, capture_output=True).stdout.strip()
                     for index in range(1, args.instances + 1)]
        if all(address and not address.endswith(":0") for address in addresses):
            return [f"http://{address}" for address in addresses]
        time.sleep(0.5)
    sys.exit(f"{service}: not every instance got a port within 60 s")


def wait_healthy(urls):
    deadline = time.monotonic() + 120
    waiting = list(urls)
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(f"{waiting[-1]}/health", timeout=2) as response:
                if response.status == 200:
                    waiting.pop()
                    if not waiting:
                        return
                    continue
        except OSError:
            pass
        time.sleep(0.5)
    sys.exit(f"not healthy within 120 s: {', '.join(waiting)}")


def reset(args):
    """The same rows, fresh API processes with empty pools and caches. Returns their URLs."""
    for index, (_, port) in enumerate(SHARDS[: args.shards]):
        url = DATABASE_URL.replace("55432", str(port))
        run([str(SEED_BINARY), "seed", "--database-url", url, "--customers", str(args.customers),
             "--shard", f"{index}/{args.shards}"])
    services = SERVICES[args.system]
    # the router first, so the API finds it; the API retries until it does
    restart = [service for service in services if not service.startswith("db")]
    run(COMPOSE + ["restart", *restart])
    # a restart may hand out the ports of a range again, so ask after it
    urls = api_urls(args)
    wait_healthy(urls)
    return urls


def measure(args, rate, directory):
    directory.mkdir(parents=True, exist_ok=True)
    urls = reset(args)
    started = time.monotonic()
    sampler = Sampler(started)
    sampler.start()
    # k6 exits non-zero when a threshold fails, which is a result and not an error.
    process = subprocess.run(
        ["k6", "run", "--quiet", str(ROOT / "bench" / "workload.js")],
        env={**os.environ,"RATE": str(rate), "BASE_URL": ",".join(urls),
             "CUSTOMERS": str(args.customers), "WARMUP": f"{args.warmup}s",
             "DURATION": f"{args.duration}s", "WRITE_SHARE": str(args.write_share),
             "SUMMARY": str(directory / "k6.json")},
        text=True, capture_output=True,
    )
    sampler.stop.set()
    sampler.join()
    sampler.write(directory / "samples.csv")
    (directory / "k6.log").write_text(process.stdout + process.stderr)
    (directory / "meta.json").write_text(json.dumps({
        "system": args.system, "rate": rate, "warmup_s": args.warmup, "duration_s": args.duration,
        "instances": args.instances, "shards": args.shards,
        "api_cpus": float(os.environ.get("API_CPUS") or 2), "router_cpus": float(os.environ.get("ROUTER_CPUS") or 2),
        "pool_per_instance": args.pool_per_instance, "customers": args.customers, "write_share": args.write_share, "k6_exit": process.returncode,
        "commit": run(["git", "-C", str(ROOT), "rev-parse", "HEAD"]).strip(), "dirty": dirty(),
        "k6": run(["k6", "version"]).strip(), "postgres": run(COMPOSE + ["exec", "-T", "db", "postgres", "-V"]).strip(),
    }, indent=2) + "\n")
    if not (directory / "k6.json").exists():
        sys.exit(f"k6 produced no summary:\n{process.stderr}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("system", choices=sorted(SERVICES), help="the system under test")
    parser.add_argument("--rates", required=True, help="comma-separated requests per second, in order")
    parser.add_argument("--runs", type=int, default=5, help="runs per rate (runs_per_level)")
    parser.add_argument("--instances", type=int, default=1, help="API instances (push and pull only)")
    parser.add_argument("--shards", type=int, default=1, choices=range(1, len(SHARDS) + 1),
                        help="databases the rows are split over (push and pull only)")
    parser.add_argument("--pool-per-instance", action="store_true",
                        help="every instance gets the whole pool, not a share of it")
    parser.add_argument("--warmup", type=int, default=30, help="seconds before the measured part")
    parser.add_argument("--duration", type=int, default=60, help="seconds of the measured part")
    parser.add_argument("--customers", type=int, default=100_000)
    parser.add_argument("--write-share", type=float, default=0.15)
    parser.add_argument("--base-url", default="http://127.0.0.1:3000")
    parser.add_argument("--results", type=Path, default=ROOT / "results")
    parser.add_argument("--allow-dirty", action="store_true", help="measure a tree with uncommitted changes")
    args = parser.parse_args()
    if dirty() and not args.allow_dirty:
        sys.exit("uncommitted changes: commit them so the recorded commit reproduces the run, or pass --allow-dirty")
    if not SEED_BINARY.exists():
        sys.exit("build the measured binaries first: just dist")
    services = SERVICES[args.system]
    if args.instances < 1 or (args.instances > 1 and args.system == "single"):
        sys.exit("--instances takes a positive number, and more than one only for push and pull")
    scale = []
    if args.instances > 1:
        os.environ["API_PORTS"] = f"{API_PORT}-{API_PORT + args.instances - 1}"
        share = 1 if args.pool_per_instance else args.instances
        os.environ["CONNECTIONS"] = str(max(POOL_CONNECTIONS // share, 1))
        scale = ["--scale", f"{services[-1]}={args.instances}"]
    if args.shards > 1 and args.system == "single":
        sys.exit("--shards is for push and pull")
    databases = [name for name, _ in SHARDS[: args.shards]]
    # the router reads its databases on its first start only, so it is made anew
    for letter, name in zip("bcd", ("db-b", "db-c", "db-d")):
        url = f"{letter}=postgres://atom:atom@{name}:5432/atom"
        os.environ[f"DATABASE_{letter.upper()}"] = url if name in databases else ""
    stray = [service for service in API_SERVICES if service not in services]
    stray += [name for name, _ in SHARDS if name not in databases]
    run(COMPOSE + ["stop", *stray])
    run(COMPOSE + ["up", "-d", "--wait", *databases])
    run(COMPOSE + ["up", "-d", "--build", "--force-recreate", "--no-deps", *scale,
                   *[service for service in services if service != "db"]])
    wait_healthy(api_urls(args))
    for rate in (int(part) for part in args.rates.split(",")):
        for number in range(1, args.runs + 1):
            directory = args.results / args.system / f"rate-{rate}" / f"run-{number}"
            print(f"{args.system} rate {rate} run {number}/{args.runs}", flush=True)
            measure(args, rate, directory)


if __name__ == "__main__":
    main()
