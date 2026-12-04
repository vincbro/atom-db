"""The growth run with shorter runs and coarser levels, without the router cap."""

import os
import subprocess
import sys
import time

sys.path.insert(0, "bench")
import report  # noqa: E402
import run as harness  # noqa: E402

root = harness.ROOT / "results" / "quick" / "grow"
if root.exists():
    sys.exit(f"{root} exists: move it away first")
os.environ["API_CPUS"] = "0.5"
subprocess.Popen(["caffeinate", "-dims", "-w", str(os.getpid())])
started = time.monotonic()


def table():
    subprocess.run([sys.executable, "-I", "bench/report.py", "grow", "--results", str(root.parent)])


for pairs in (1, 2, 4):
    directory = root / f"pairs-{pairs}"
    passing = ["push", "pull"]
    for per_pair in (2800, 3200, 3600, 4000, 4400):
        rate = per_pair * pairs
        for system in list(passing):
            print(f"{(time.monotonic() - started) / 60:.0f} min: {pairs} pairs, {system}, {rate} req/s", flush=True)
            subprocess.run(harness.COMPOSE + ["stop"], capture_output=True)
            status = subprocess.run(
                [sys.executable, "-I", "bench/run.py", system, "--rates", str(rate), "--results", str(directory),
                 "--instances", str(pairs), "--shards", str(pairs), "--pool-per-instance",
                 "--runs", "3", "--warmup", "15", "--duration", "30"]).returncode
            if status or not report.passes(report.read_levels(directory / system)[rate]):
                passing.remove(system)
        if not passing:
            break
    # after every size, so there is a table even if the run is stopped
    table()
subprocess.run(harness.COMPOSE + ["stop"], capture_output=True)
print("done")
