#!/usr/bin/env python3
"""Compare binaries on data other than TSBS: workloads.py <workload>[,<workload>...] <name>=<binary>...

Workloads:
  rw         Prometheus remote write, 50k series with 8 labels, 6M samples, as fast as the server accepts them
  rw-paced   the same at a fixed rate of 125k samples/s, 10M samples, so both sides see the same flush schedule
  others     3M samples of one kind of values over /api/v1/import/prometheus, see DATASETS

Prints CPU until settled, peak RSS, sizes and numbers of parts (settled and after a forced merge) and a hash of the
exported samples, which must be equal for all the binaries. The servers and the clients are pinned like in run.py.
"""
import hashlib, json, os, random, shutil, signal, subprocess, sys, time, urllib.request
from concurrent.futures import ThreadPoolExecutor

sys.dont_write_bytecode = True
sys.path.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../tools"))
import run
import upstream

REF = os.path.expanduser("~/esmetrics-ref")
WORK = os.environ.get("WORK", f"{REF}/work/workloads")
PORT = int(os.environ.get("PORT", 18533))
T0, SERIES, SAMPLES = 1766000000000, 600, 5000


def walk(decimals, step):
    def value(r, s, i, prev):
        x = r.uniform(0, 100) if prev is None else prev[1] + r.gauss(0, step)
        return round(x, decimals), x
    return value


def counter(r, s, i, prev):
    x = 0 if prev is None else prev[1] + r.randrange(0, 1000 * (1 + s % 7))
    return x, x


def float_counter(r, s, i, prev):
    x = 0.0 if prev is None else prev[1] + r.random() * 15
    return round(x, 2), x


def sparse(r, s, i, prev):
    x = r.randrange(0, 50) if r.random() < 0.005 else prev[1] if prev else 0
    return x if r.random() < 0.1 or s % 2 else None, x


def pod_labels(s, i):
    pod = f"app-{s % 1000}-{i // 10:04x}{s * 2654435761 % 2**32:08x}"
    return f'http_requests_total{{pod="{pod}",ns="ns{s % 30}",code="{s % 5 + 200}"}}'


def host_labels(s, i):
    return f'm{s % 20}{{instance="host-{s // 20}:9100",job="node",dc="eu-{s % 3}"}}'


# name: (values, options). A value function returns the value to store (None skips it) and the state for the next one.
DATASETS = {
    "random-float": (lambda r, s, i, prev: (r.random() * 1000,), {}),
    "gauge-3-decimals": (walk(3, 0.5), {}),
    "gauge-full-precision": (walk(15, 0.5), {}),
    "int-counter": (counter, {}),
    "float-counter": (float_counter, {}),
    "sparse-gauge": (sparse, {}),
    "irregular-timestamps": (walk(1, 1.0), {"jitter": 3000}),
    "small-int": (lambda r, s, i, prev: (r.randrange(0, 5),), {}),
    "periodic-0-1": (lambda r, s, i, prev: (i // (3 + s % 40) % 2,), {}),
    "churn": (lambda r, s, i, prev: (r.randrange(0, 100),), {"series": 20000, "samples": 150, "labels": pod_labels}),
}


def generate(name):
    path = f"{WORK}/{name}.txt"
    if os.path.exists(path):
        return
    value, o = DATASETS[name]
    series, samples = o.get("series", SERIES), o.get("samples", SAMPLES)
    labels, jitter = o.get("labels", host_labels), o.get("jitter")
    r, prev = random.Random(42), [None] * series
    with open(path + ".tmp", "w", buffering=1 << 20) as f:
        for i in range(samples):
            for s in range(series):
                prev[s] = value(r, s, i, prev[s])
                if prev[s][0] is not None:
                    timestamp = T0 + i * 15000 + (r.randrange(-jitter, jitter) if jitter else 0)
                    f.write(f"{labels(s, i)} {prev[s][0]!r} {timestamp}\n")
    os.rename(path + ".tmp", path)


def rwsend():
    """Builds the remote write client with the vendored snappy of the Go sources."""
    src = f"{WORK}/rwsend"
    if not os.path.exists(f"{src}/rwsend"):
        shutil.copytree(f"{upstream.HOME}/VictoriaMetrics/vendor/github.com/golang/snappy", f"{src}/snappy", dirs_exist_ok=True)
        shutil.copy(f"{os.path.dirname(os.path.abspath(__file__))}/rwsend/main.go", src)
        with open(f"{src}/snappy/go.mod", "w") as f:
            f.write("module github.com/golang/snappy\n")
        with open(f"{src}/go.mod", "w") as f:
            f.write("module rwsend\n\ngo 1.24\n\nrequire github.com/golang/snappy v0.0.0\n\n"
                    "replace github.com/golang/snappy => ./snappy\n")
        subprocess.run(["go", "build", "-o", "rwsend", "."], cwd=src, check=True)
    return f"{src}/rwsend"


def chunks(path):
    with open(path, "rb") as f:
        while b := f.read(1 << 20):
            yield b + f.readline()


def load(base, workload):
    if workload.startswith("rw"):
        args = ["500", "200", "400"] if workload == "rw-paced" else ["500", "120"]
        subprocess.run(["taskset", "-c", run.CLIENT_CPUS, rwsend(), f"{base}/api/v1/write", *args], check=True)
        return
    url = f"{base}/api/v1/import/prometheus"
    with ThreadPoolExecutor(4) as ex:
        list(ex.map(lambda b: urllib.request.urlopen(url, data=b).read(), chunks(f"{WORK}/{workload}.txt")))


def export_hash(base):
    """The number of samples and a hash of them. Only 9 digits of values are compared: full-precision floats are rounded
    differently depending on how samples are split into blocks, so two runs of the same Go binary differ in the last digit."""
    n = acc = 0
    with urllib.request.urlopen(base + "/api/v1/export?match[]=%7B__name__!=%22%22%7D", timeout=3600) as r:
        for line in r:
            j = json.loads(line)
            key = json.dumps([sorted(j["metric"].items()), [f"{v:.9g}" for v in j["values"]], j["timestamps"]])
            n += len(j["values"])
            acc ^= int.from_bytes(hashlib.md5(key.encode()).digest(), "big")
    return f"{n} {acc:032x}"


def stop(proc):
    proc.send_signal(signal.SIGINT)
    proc.wait(300)


def sizes(data):
    """The size without cache/ and the numbers of data and index parts."""
    usage = run.dir_usage(data)
    size = lambda key: usage.get(key, {"bytes": 0})["bytes"]
    parts = lambda name, f: sum(f in files for _, _, files in os.walk(f"{data}/data/{name}"))
    return {"mb": round((size("total") - size("dir:cache")) / 1e6, 3),
            "timestamps_mb": round(size("file:data/timestamps.bin") / 1e6, 3),
            "data_parts": parts("small", "timestamps.bin") + parts("big", "timestamps.bin"),
            "index_parts": parts("indexdb", "items.bin")}


def measure(name, binary, workload):
    data = f"{WORK}/data-{name}"
    shutil.rmtree(data, ignore_errors=True)
    res = {"workload": workload, "name": name}
    with open(f"{WORK}/server-{name}.log", "w") as log:
        proc, base = run.start(binary, data, PORT, [], log)
        try:
            start = time.time()
            load(base, workload)
            res["load_wall_s"] = round(time.time() - start, 1)
            run.get(base + "/internal/force_flush", method="POST")
            run.wait_settled(base, proc.pid)
            res["cpu_s"] = run.cpu_seconds(proc.pid)
            res["peak_rss_mb"] = round(run.status_kb(proc.pid)["VmHWM"] / 1024)
            res["export"] = export_hash(base)
        finally:
            stop(proc)
        res["settled"] = sizes(data)
        proc, base = run.start(binary, data, PORT, [], log)
        try:
            run.get(base + "/internal/force_merge", method="POST")
            time.sleep(2)
            run.wait_settled(base, proc.pid)
        finally:
            stop(proc)
        res["merged"] = sizes(data)
    shutil.rmtree(data)
    return res


def main():
    os.makedirs(WORK, exist_ok=True)
    os.sched_setaffinity(0, {int(c) for c in run.CLIENT_CPUS.split(",")})
    binaries = [a.split("=", 1) for a in sys.argv[2:]]
    failed = False
    for workload in sys.argv[1].split(","):
        if not workload.startswith("rw"):
            generate(workload)
        results = []
        for name, binary in binaries:
            results.append(measure(name, os.path.expanduser(binary), workload))
            print(json.dumps(results[-1]), flush=True)
        if len({r["export"] for r in results}) > 1:
            print(f"{workload}: the exports DIFFER", flush=True)
            failed = True
    sys.exit(failed)


if __name__ == "__main__":
    main()
