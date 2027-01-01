#!/usr/bin/env python3
"""Runs the benchmarks of Go and Rust in turns and decides whether Rust still wins: see README.md, "The check of every port".

The last line is `verdict: ok` or `verdict: failed`. Without this line nothing was decided, e.g. because the host was busy for hours."""
import argparse, contextlib, os, signal, subprocess, sys, time

import compare, osproc

HERE = os.path.dirname(os.path.abspath(__file__))
IDLE_WAIT, RUN_LIMIT = 3 * 3600, 2 * 3600


def busy():
    state = osproc.host_state()
    if osproc.WINDOWS:
        return float(state["cpu_percent_start"].replace(",", ".")) > 10
    return state["loadavg_start"][0] > 0.5


def wait_idle():
    deadline = time.time() + IDLE_WAIT
    while busy():
        if time.time() > deadline:
            sys.exit("the host is busy")
        time.sleep(20)


def measure(script, name, program):
    """One run. A hanging server must not stop everything, so the whole process tree ends after the limit."""
    wait_idle()
    print(f"{time.strftime('%H:%M:%S')} {name}", flush=True)
    extra = {} if osproc.WINDOWS else {"start_new_session": True}
    p = subprocess.Popen([sys.executable, f"{HERE}/{script}", "--name", name, *program], stdout=subprocess.DEVNULL, **extra)
    try:
        code = p.wait(RUN_LIMIT)
    except subprocess.TimeoutExpired:
        if osproc.WINDOWS:
            subprocess.run(["taskkill", "/f", "/t", "/pid", str(p.pid)])
        else:
            os.killpg(p.pid, signal.SIGKILL)
        p.wait()
        return f"{name} didn't end within {RUN_LIMIT} s"
    if not osproc.WINDOWS:
        # Servers which a failed run left behind.
        with contextlib.suppress(ProcessLookupError):
            os.killpg(p.pid, signal.SIGKILL)
    return f"{name} ended with exit code {code}" if code else None


def is_guard_rail(metric):
    return "higher" in metric or metric.endswith("mean ms")


def judge(sides):
    """Prints the comparison and returns what fails."""
    if found := compare.side_problems(sides):
        print("\n".join(found))
        return found
    failed = []
    for metric, go, rust, better in compare.table(sides):
        worse = max(rust) < min(go) if "higher" in metric else min(rust) > max(go)
        bad = worse if is_guard_rail(metric) else not better and not metric.startswith("Avg")
        compare.show(metric, go, rust, "FAILED" if bad else "ok" if better else "level")
        failed += [metric] if bad else []
    return failed


def settled(name):
    result = compare.load([name])[0]
    return result["settled"] and result["merge_settled"]


def run_once(side, name, script, program):
    """Returns what is wrong with Rust. Failures of Go say nothing about the port: after the second one nothing can be decided."""
    for _ in range(2):
        error = measure(script, name, program) or (None if settled(name) else f"{name} didn't settle")
        if not error or side == "rust":
            return error
        print(error)
    sys.exit("Go failed twice")


def contest(kind, script, programs):
    """Returns what fails."""
    names = {side: [] for side in programs}
    for numbers in [1, 2, 3], [4, 5]:
        for i in numbers:
            for side, program in programs.items():
                name = f"check-{kind}-{side}-{i}"
                if error := run_once(side, name, script, program):
                    print(error)
                    return [error]
                names[side].append(name)
        print(f"\n{kind}, {len(names['go'])} runs per side: Go, Rust")
        failed = judge([compare.load(names["go"]), compare.load(names["rust"])])
        if not failed:
            break
    return failed


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--go-single", required=True, help="directory with victoria-metrics")
    p.add_argument("--go-cluster", required=True, help="directory with vmstorage, vminsert and vmselect")
    p.add_argument("--rust", required=True, help="directory with all the programs")
    a = p.parse_args()
    a.go_single, a.go_cluster, a.rust = map(os.path.expanduser, (a.go_single, a.go_cluster, a.rust))
    failed = contest("single", "run.py", {side: ["--binary", osproc.binary(d, "victoria-metrics")] for side, d in (("go", a.go_single), ("rust", a.rust))})
    failed += contest("cluster", "run_cluster.py", {"go": ["--bin-dir", a.go_cluster], "rust": ["--bin-dir", a.rust]})
    print("\n" + "\n".join(f"failed: {f}" for f in failed))
    print("verdict: failed" if failed else "verdict: ok")
