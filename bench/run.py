#!/usr/bin/env python3
"""Run one TSBS cycle against one VictoriaMetrics-compatible binary. See README.md."""
import argparse, hashlib, json, os, re, shutil, signal, subprocess, threading, time, urllib.request

QUERY_TYPES = ["single-groupby-1-1-1", "single-groupby-1-1-12", "single-groupby-1-8-1",
               "single-groupby-5-1-1", "single-groupby-5-1-12", "single-groupby-5-8-1",
               "cpu-max-all-1", "cpu-max-all-8",
               "double-groupby-1", "double-groupby-5", "double-groupby-all"]
TICKS = os.sysconf("SC_CLK_TCK")
SERVER_CPUS, CLIENT_CPUS = "0,1,4,5", "2,3,6,7"


def cpu_seconds(pid):
    with open(f"/proc/{pid}/stat") as f:
        fields = f.read().rsplit(")", 1)[1].split()
    return (int(fields[11]) + int(fields[12])) / TICKS


def sha256(path):
    with open(path, "rb") as f:
        return hashlib.sha256(f.read()).hexdigest()


def cpu_model():
    with open("/proc/cpuinfo") as f:
        m = re.search(r"^model name\s*:\s*(.+)$", f.read(), re.M)
    return m[1] if m else None


def status_kb(pid):
    with open(f"/proc/{pid}/status") as f:
        return {k: int(v) for k, v in re.findall(r"^(Vm\w+|Rss\w+):\s+(\d+) kB", f.read(), re.M)}


class MemSampler(threading.Thread):
    def __init__(self, pid):
        super().__init__(daemon=True)
        self.pid, self.stop, self.rss, self.anon = pid, threading.Event(), [], []

    def run(self):
        while not self.stop.wait(0.1):
            try:
                s = status_kb(self.pid)
            except (FileNotFoundError, ProcessLookupError):
                return
            self.rss.append(s.get("VmRSS", 0))
            self.anon.append(s.get("RssAnon", 0))

    def summary(self, start=0):
        rss, anon = self.rss[start:], self.anon[start:]
        mb = lambda kb: round(kb / 1024, 1)
        return {"peak_rss_mb": mb(max(rss)), "peak_anon_mb": mb(max(anon)),
                "avg_rss_mb": mb(sum(rss) / len(rss)), "avg_anon_mb": mb(sum(anon) / len(anon))}


def dir_usage(path):
    out, seen = {}, set()
    for root, _, files in os.walk(path):
        for name in files:
            st = os.lstat(os.path.join(root, name))
            if st.st_ino in seen:
                continue
            seen.add(st.st_ino)
            top = os.path.relpath(root, path).split(os.sep)[0]
            for key in ("total", f"dir:{top}", f"file:{top}/{name}"):
                cur = out.setdefault(key, [0, 0])
                cur[0] += st.st_size
                cur[1] += st.st_blocks * 512
    return {k: {"bytes": v[0], "allocated": v[1]} for k, v in sorted(out.items())}


def get(url, timeout=3600, method="GET"):
    with urllib.request.urlopen(urllib.request.Request(url, method=method), timeout=timeout) as r:
        return r.read().decode()


def metric_sum(base, prefix):
    lines = [l for l in get(base + "/metrics").splitlines() if l.startswith(prefix)]
    return sum(float(l.rsplit(" ", 1)[1]) for l in lines)


def wait_settled(base, pid, idle=5.0, limit=600):
    """Wait until merges are done and the process used <5% of one CPU for `idle` seconds."""
    deadline, quiet_since, last = time.time() + limit, None, cpu_seconds(pid)
    while time.time() < deadline:
        time.sleep(1)
        cur = cpu_seconds(pid)
        busy = cur - last > 0.05 or metric_sum(base, "vm_active_merges") > 0
        last = cur
        if busy:
            quiet_since = None
        elif quiet_since is None:
            quiet_since = time.time()
        elif time.time() - quiet_since >= idle:
            return True
    return False


def start(binary, data, port, extra, log):
    args = ["taskset", "-c", SERVER_CPUS, binary, f"-storageDataPath={data}",
            f"-httpListenAddr=127.0.0.1:{port}", "-retentionPeriod=100y", *extra]
    proc = subprocess.Popen(args, stdout=log, stderr=log)
    base = f"http://127.0.0.1:{port}"
    for _ in range(600):
        if proc.poll() is not None:
            raise SystemExit(f"server exited with {proc.returncode}")
        try:
            get(base + "/health", 1)
            return proc, base
        except OSError:
            time.sleep(0.1)
    raise SystemExit("server did not start")


def client(tool, *args):
    cmd = ["taskset", "-c", CLIENT_CPUS, tool, *args]
    p = subprocess.run(cmd, capture_output=True, text=True)
    if p.returncode != 0:
        raise SystemExit(f"{cmd} failed:\n{p.stdout}\n{p.stderr}")
    return p.stdout + p.stderr


def run(a):
    data = os.path.join(a.work, f"data-{a.name}")
    shutil.rmtree(data, ignore_errors=True)
    log = open(os.path.join(a.work, f"server-{a.name}.log"), "w")
    res = {"name": a.name, "binary": a.binary, "binary_sha256": sha256(a.binary), "flags": a.flag,
           "cpu_model": cpu_model(), "dataset": a.dataset, "loadavg_start": os.getloadavg()}
    proc, base = start(a.binary, data, a.port, a.flag, log)
    mem = MemSampler(proc.pid)
    mem.start()
    try:
        t0 = time.time()
        out = client(f"{a.tools}/tsbs_load_victoriametrics", f"--file={a.dataset}/load.influx",
                     f"--urls={base}/write", "--workers=4", "--batch-size=10000", "--reporting-period=0")
        res["load_wall_s"] = round(time.time() - t0, 2)
        m = re.search(r"loaded (\d+) metrics in ([\d.]+)sec .*?mean rate ([\d.]+) metrics/sec", out)
        res["samples"], res["ingest_rate"] = int(m[1]), float(m[3])
        res["load_cpu_s_client_done"] = cpu_seconds(proc.pid)
        get(base + "/internal/force_flush", method="POST")
        res["settled"] = wait_settled(base, proc.pid)
        res["load_cpu_s"] = cpu_seconds(proc.pid)
        res["rows_in_storage"] = metric_sum(base, 'vm_rows{type="storage/')
        res["load_mem"] = mem.summary()
        res["storage_live"] = dir_usage(data)

        q_start, q_mem = cpu_seconds(proc.pid), len(mem.rss)
        res["queries"] = {}
        for qt in a.queries or QUERY_TYPES:
            c0 = cpu_seconds(proc.pid)
            out = client(f"{a.tools}/tsbs_run_queries_victoriametrics", f"--file={a.dataset}/q-{qt}.dat",
                         f"--urls={base}", "--workers=4", "--print-interval=0")
            m = re.findall(r"min:\s*([\d.]+)ms, med:\s*([\d.]+)ms, mean:\s*([\d.]+)ms, max:\s*([\d.]+)ms", out)[-1]
            res["queries"][qt] = {"cpu_s": round(cpu_seconds(proc.pid) - c0, 2), "med_ms": float(m[1]),
                                  "mean_ms": float(m[2]), "max_ms": float(m[3])}
        res["query_cpu_s"] = round(cpu_seconds(proc.pid) - q_start, 2)
        res["query_mem"] = mem.summary(q_mem)
        res["peak_mem"] = dict(mem.summary(), vm_hwm_mb=round(status_kb(proc.pid)["VmHWM"] / 1024, 1))
        res["cpu_s"] = cpu_seconds(proc.pid)
    finally:
        mem.stop.set()
        proc.send_signal(signal.SIGINT)
        proc.wait(300)
    res["storage_settled"] = dir_usage(data)

    if not a.no_merge:
        proc, base = start(a.binary, data, a.port, a.flag, log)
        try:
            get(base + "/internal/force_merge", method="POST")
            time.sleep(2)
            res["merge_settled"] = wait_settled(base, proc.pid)
            res["force_merge_cpu_s"] = cpu_seconds(proc.pid)
        finally:
            proc.send_signal(signal.SIGINT)
            proc.wait(300)
        res["storage_merged"] = dir_usage(data)
    if not a.keep:
        shutil.rmtree(data)
    return res


if __name__ == "__main__":
    home = os.path.expanduser("~/esmetrics-ref")
    p = argparse.ArgumentParser()
    p.add_argument("--binary", required=True)
    p.add_argument("--name", required=True)
    p.add_argument("--dataset", default=f"{home}/data/cpu-4000-1d")
    p.add_argument("--work", default=f"{home}/work")
    p.add_argument("--tools", default=f"{home}/bin")
    p.add_argument("--port", type=int, default=18428)
    p.add_argument("--flag", action="append", default=[], help="extra server flag (disqualifies the run)")
    p.add_argument("--queries", nargs="*")
    p.add_argument("--no-merge", action="store_true")
    p.add_argument("--keep", action="store_true")
    a = p.parse_args()
    os.makedirs(a.work, exist_ok=True)
    result = run(a)
    path = os.path.join(a.work, f"result-{a.name}.json")
    with open(path, "w") as f:
        json.dump(result, f, indent=1)
    print(json.dumps({k: v for k, v in result.items() if not k.startswith("storage_")}, indent=1))
    for k in ("storage_live", "storage_settled", "storage_merged"):
        for name, v in result.get(k, {}).items():
            print(f"{k:16} {name:45} {v['bytes']:>13,} {v['allocated']:>13,}")
