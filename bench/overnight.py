#!/usr/bin/env python3
"""Run every experiment of the essay in one session, on an idle machine, and fill results.yaml.

    bench/overnight.py                 # everything but scaling and growth, roughly 6 hours
    bench/overnight.py --only grow ceiling   # push and pull as APIs and databases grow together
    bench/overnight.py --rehearse      # every step once and short, about 15 minutes
    bench/overnight.py --only move outage

A real session refuses to start on a tree with uncommitted changes (results/ and writeups/ aside), on
battery, or with containers of another project running. The machine is kept awake while it
runs. A step that fails is noted and the rest go on; the summary at the end lists them.
Raw results of an earlier session are moved to results/previous/<time>/ first.
Everything is logged to <results>/overnight.log.
"""

import argparse
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import report  # noqa: E402
import run as harness  # noqa: E402

BENCH = harness.ROOT / "bench"
STEPS = ("experiments", "capacity", "resources", "scaling", "outage", "move", "grow", "ceiling")
# these are left out of a session unless asked for with --only
SESSION = tuple(step for step in STEPS if step not in ("scaling", "grow", "ceiling"))
RATES = (4000, 7000, 8000, 9000, 10000, 11000, 12000, 13000)
# push on more databases is run until a rate fails, so this goes further up
SCALING_RATES = RATES + (14000, 16000, 18000, 20000, 24000)
LATENCY_RPS = 4000
INSTANCES = (2, 4, 8, 16)
# one API instance per database; the API is held small so that it is the limit, not the database
PAIRS = (1, 2, 4)
GROW_API_CPUS = 0.5
# offered load per pair, tried upwards until a system fails
PAIR_RATES = (2800, 3000, 3200, 3400, 3600, 3800, 4000, 4400, 4800)
# the router's limit in the ceiling step: artificial, to bring its ceiling within reach
CEILING_ROUTER_CPUS = 0.25
# the capped pull router gives out below the pairs' own limit, so these start lower
CEILING_RATES = (2000, 2400) + PAIR_RATES
# (variant, lease in ms): strict at every lease for the table, all three at 5 s
OUTAGES = (("push-strict", 1000), ("push-strict", 5000), ("push-strict", 15000), ("push-soft", 5000), ("pull", 5000))


class Session:
    def __init__(self, args):
        self.args = args
        self.results = args.results
        self.failed = []
        self.log = None

    def say(self, line):
        stamped = f"{time.strftime('%H:%M:%S')} {line}"
        print(stamped, flush=True)
        self.log.write(stamped + "\n")
        self.log.flush()

    def call(self, script, *arguments):
        """One bench script. Its output goes to the log, and a failure is noted."""
        words = [str(word) for word in arguments]
        if self.args.allow_dirty and script != "report.py":
            words.append("--allow-dirty")
        self.say(f"{script} {' '.join(words)}")
        status = subprocess.run([sys.executable, "-I", str(BENCH / script), *words],
                                stdout=self.log, stderr=subprocess.STDOUT).returncode
        if status:
            self.failed.append(f"{script} {' '.join(words)}")
            self.say(f"  FAILED with status {status}")
        return status == 0

    def stop_containers(self):
        subprocess.run(harness.COMPOSE + ["--profile", "move", "stop"], capture_output=True)

    def load(self, system, rates, results, *extra):
        quick = ["--runs", 1, "--warmup", 3, "--duration", 10] if self.args.rehearse else []
        self.stop_containers()
        return self.call("run.py", system, "--rates", ",".join(map(str, rates)), "--results", results, *quick, *extra)

    def experiments(self):
        for name in ("propagation", "disconnect"):
            self.stop_containers()
            self.call("experiments.py", name, "--results", self.results, "--yaml", report.YAML)

    def capacity(self):
        rates = (500, LATENCY_RPS) if self.args.rehearse else RATES
        for system in ("single", "push", "pull"):
            if self.load(system, rates, self.results):
                self.call("report.py", system, "--results", self.results, "--load-rps", LATENCY_RPS)

    def resources(self):
        """The router at 70 percent of the capacity measured in this session."""
        for system in ("push", "pull"):
            levels = report.read_levels(self.results / system)
            capacity = report.capacity_of(levels)
            if capacity is None:
                self.failed.append(f"resources {system}: no capacity measured")
                continue
            for instances in INSTANCES[:2] if self.args.rehearse else INSTANCES:
                self.load(system, [capacity * 7 // 10], self.results / "resources" / f"instances-{instances}",
                          "--instances", instances)
        self.call("report.py", "resources", "--results", self.results)

    def scaling(self):
        # one database is the push capacity run, so it is not measured twice
        one = self.results / "scaling" / "shards-1" / "push"
        if (self.results / "push").exists():
            shutil.copytree(self.results / "push", one, dirs_exist_ok=True)
        for shards in (2,) if self.args.rehearse else (2, 4):
            directory = self.results / "scaling" / f"shards-{shards}"
            for rate in (500,) if self.args.rehearse else SCALING_RATES:
                if not self.load("push", [rate], directory, "--shards", shards):
                    break
                # rates go up until one fails, which is what makes the capacity known
                if not report.passes(report.read_levels(directory / "push")[rate]):
                    break
        self.call("report.py", "scaling", "--results", self.results)

    def grow(self):
        self.grown("grow", PAIRS, PAIR_RATES, router_cpus=None)

    def ceiling(self):
        """The largest setup again with a small router, for both systems."""
        self.grown("grow-capped", PAIRS[-1:], CEILING_RATES, router_cpus=CEILING_ROUTER_CPUS)

    def grown(self, name, pairs, rates, router_cpus):
        """Push and pull take turns at each rate, so that drift during the night hits both."""
        root = self.results / name
        if root.exists():
            aside = self.results / "previous" / f"{name}-{time.strftime('%Y%m%d-%H%M%S')}"
            aside.parent.mkdir(parents=True, exist_ok=True)
            root.rename(aside)
        quick = ["--runs", 1, "--warmup", 3, "--duration", 10] if self.args.rehearse else ["--runs", 3]
        os.environ["API_CPUS"] = str(GROW_API_CPUS)
        if router_cpus:
            os.environ["ROUTER_CPUS"] = str(router_cpus)
        try:
            for count in pairs[:2] if self.args.rehearse else pairs:
                directory = root / f"pairs-{count}"
                passing = ["push", "pull"]
                for per_pair in rates[:1] if self.args.rehearse else rates:
                    rate = per_pair * count
                    for system in list(passing):
                        self.stop_containers()
                        ran = self.call("run.py", system, "--rates", rate, "--results", directory,
                                        "--instances", count, "--shards", count, "--pool-per-instance", *quick)
                        if not ran or not report.passes(report.read_levels(directory / system)[rate]):
                            passing.remove(system)
                    if not passing:
                        break
        finally:
            os.environ.pop("API_CPUS", None)
            os.environ.pop("ROUTER_CPUS", None)
        self.call("report.py", name, "--results", self.results)

    def outage(self):
        quick = ["--runs", 1, "--before", 5, "--outage", 8, "--after", 8] if self.args.rehearse else []
        for variant, ttl_ms in OUTAGES:
            self.stop_containers()
            self.call("outage.py", variant, "--ttl-ms", ttl_ms, "--results", self.results / "outage", *quick)
        self.call("report.py", "outage", "--results", self.results)

    def move(self):
        quick = ["--runs", 1, "--duration", 70, "--move-after", 3] if self.args.rehearse else ["--runs", 5, "--duration", 90]
        self.stop_containers()
        self.call("move.py", "--results", self.results / "move", *quick)
        self.call("report.py", "move", "--results", self.results)


def refuse_if_not_idle(args):
    if harness.dirty() and not args.allow_dirty:
        sys.exit("uncommitted changes: commit them, so every result names the code it ran")
    # a rehearsal measures nothing, so it does not need the machine to itself
    if not args.rehearse and "AC Power" not in subprocess.run(["pmset", "-g", "batt"], capture_output=True, text=True).stdout:
        sys.exit("on battery: plug the machine in")
    listed = subprocess.run(["docker", "ps", "--format", '{{.Label "com.docker.compose.project"}} {{.Names}}'],
                            capture_output=True, text=True)
    if listed.returncode:
        sys.exit("docker is not running")
    others = [line for line in listed.stdout.splitlines() if not line.startswith("atom ")]
    if others and not args.rehearse:
        sys.exit("stop the other containers first:\n  " + "\n  ".join(others))


def set_aside(results):
    earlier = [results / name for name in
               ("single", "push", "pull", "resources", "scaling", "outage", "move", "propagation", "disconnect",
                "grow", "grow-capped")]
    earlier = [path for path in earlier if path.exists()]
    if earlier:
        aside = results / "previous" / time.strftime("%Y%m%d-%H%M%S")
        aside.mkdir(parents=True)
        for path in earlier:
            path.rename(aside / path.name)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--rehearse", action="store_true",
                        help="short runs into target/rehearsal, leaving results/ and results.yaml alone")
    parser.add_argument("--only", nargs="+", choices=STEPS, help="these steps, keeping what is there already")
    parser.add_argument("--allow-dirty", action="store_true")
    args = parser.parse_args()
    refuse_if_not_idle(args)
    args.results = harness.ROOT / "results"
    if args.rehearse:
        args.results = harness.ROOT / "target" / "rehearsal"
        shutil.rmtree(args.results, ignore_errors=True)
        args.results.mkdir(parents=True)
        copy = args.results / "results.yaml"
        shutil.copy(report.YAML, copy)
        # the bench scripts this starts read it too
        os.environ["ATOM_RESULTS_YAML"] = str(copy)
        report.YAML = copy
    elif not args.only:
        set_aside(args.results)
    args.results.mkdir(parents=True, exist_ok=True)
    # keeps the machine and its disk awake for as long as this process lives
    subprocess.Popen(["caffeinate", "-dims", "-w", str(os.getpid())])

    session = Session(args)
    with open(args.results / "overnight.log", "a") as log:
        session.log = log
        subprocess.run(["just", "dist"], cwd=harness.ROOT, stdout=log, stderr=subprocess.STDOUT, check=True)
        for step in args.only or SESSION:
            session.say(f"== {step}")
            try:
                getattr(session, step)()
            except Exception as error:  # one broken step must not cost the rest of the night
                session.failed.append(f"{step}: {error!r}")
                session.say(f"  FAILED: {error!r}")
        session.stop_containers()
        session.say("== done" if not session.failed else "== done, with failures:")
        for line in session.failed:
            session.say(f"  {line}")
    sys.exit(1 if session.failed else 0)


if __name__ == "__main__":
    main()
