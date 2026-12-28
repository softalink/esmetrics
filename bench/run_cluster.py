#!/usr/bin/env python3
"""Run one TSBS cycle against a cluster of one vminsert, two vmstorage and one vmselect. See README.md, "Cluster"."""
import argparse, json, os, re, shutil, signal, subprocess, threading, time

import run as single

NODES = ("storage1", "storage2", "insert", "select")
STORAGES = NODES[:2]


def binary(directory, app):
    return next(p for p in (f"{directory}/{app}", f"{directory}/{app}-prod") if os.path.exists(p))


class Cluster:
    def __init__(self, directory, data, port, log, nodes=NODES):
        ports = {n: port + 10 * i for i, n in enumerate(NODES)}
        listen = lambda n: f"-httpListenAddr=127.0.0.1:{ports[n]}"
        args = {n: [binary(directory, "vmstorage"), listen(n), f"-storageDataPath={data}/{n}", "-retentionPeriod=100y",
                    f"-vminsertAddr=127.0.0.1:{ports[n] + 1}", f"-vmselectAddr=127.0.0.1:{ports[n] + 2}"] for n in STORAGES}
        peers = lambda offset: "-storageNode=" + ",".join(f"127.0.0.1:{ports[n] + offset}" for n in STORAGES)
        args["insert"] = [binary(directory, "vminsert"), listen("insert"), peers(1)]
        args["select"] = [binary(directory, "vmselect"), listen("select"), peers(2), f"-cacheDataPath={data}/cache"]
        self.base = {n: f"http://127.0.0.1:{ports[n]}" for n in nodes}
        self.procs = {}
        for n in nodes:
            self.procs[n] = subprocess.Popen(["taskset", "-c", single.SERVER_CPUS, *args[n]], stdout=log, stderr=log)
            self.wait_ready(n)

    def wait_ready(self, n):
        for _ in range(600):
            if self.procs[n].poll() is not None:
                self.stop()
                raise SystemExit(f"{n} exited with {self.procs[n].returncode}")
            try:
                return single.get(self.base[n] + "/health", 1)
            except OSError:
                time.sleep(0.1)
        self.stop()
        raise SystemExit(f"{n} did not start")

    def cpu(self):
        return {n: single.cpu_seconds(p.pid) for n, p in self.procs.items()}

    def storages(self, action):
        return [action(self.base[n]) for n in STORAGES]

    def rows(self):
        return sum(self.storages(lambda b: single.metric_sum(b, 'vm_rows{type="storage/')))

    def wait_settled(self, idle=5.0, limit=600):
        """As in run.py, for the CPU time of all the processes together."""
        deadline, quiet_since, last = time.time() + limit, None, sum(self.cpu().values())
        while time.time() < deadline:
            time.sleep(1)
            cur = sum(self.cpu().values())
            merges = sum(self.storages(lambda b: single.metric_sum(b, "vm_active_merges")))
            busy = cur - last > 0.05 * len(self.procs) or merges > 0
            last = cur
            if busy:
                quiet_since = None
            elif quiet_since is None:
                quiet_since = time.time()
            elif time.time() - quiet_since >= idle:
                return True
        return False

    def stop(self):
        # The storage nodes come last, so that they get what vminsert still holds.
        for n in ("insert", "select", *STORAGES):
            p = self.procs.get(n)
            if p and p.poll() is None:
                p.send_signal(signal.SIGINT)
                p.wait(300)


class MemSampler(threading.Thread):
    """Samples the sum over all the processes."""
    summary = single.MemSampler.summary

    def __init__(self, procs):
        super().__init__(daemon=True)
        self.procs, self.stop, self.rss, self.anon = procs, threading.Event(), [], []

    def run(self):
        while not self.stop.wait(0.1):
            try:
                states = [single.status_kb(p.pid) for p in self.procs.values()]
            except (FileNotFoundError, ProcessLookupError):
                return
            self.rss.append(sum(s.get("VmRSS", 0) for s in states))
            self.anon.append(sum(s.get("RssAnon", 0) for s in states))


def run(a):
    data = os.path.join(a.work, f"data-{a.name}")
    shutil.rmtree(data, ignore_errors=True)
    os.makedirs(data)
    log = open(os.path.join(a.work, f"server-{a.name}.log"), "w")
    hashes = {app: single.sha256(binary(a.bin_dir, app)) for app in ("vmstorage", "vminsert", "vmselect")}
    res = {"name": a.name, "binary": a.bin_dir, "binary_sha256": " ".join(hashes.values()), "flags": [], "cluster": True,
           "cpu_model": single.cpu_model(), "dataset": a.dataset, "loadavg_start": os.getloadavg()}
    cluster = Cluster(a.bin_dir, data, a.port, log)
    mem = MemSampler(cluster.procs)
    mem.start()
    total = lambda: sum(cluster.cpu().values())
    try:
        t0 = time.time()
        out = single.client(f"{a.tools}/tsbs_load_victoriametrics", f"--file={a.dataset}/load.influx",
                            f"--urls={cluster.base['insert']}/insert/0/influx/write", "--workers=4", "--batch-size=10000",
                            "--reporting-period=0")
        res["load_wall_s"] = round(time.time() - t0, 2)
        m = re.search(r"loaded (\d+) metrics in ([\d.]+)sec .*?mean rate ([\d.]+) metrics/sec", out)
        res["samples"], res["ingest_rate"] = int(m[1]), float(m[3])
        # vminsert sends its buffers to the storage nodes within a second.
        time.sleep(2)
        cluster.storages(lambda b: single.get(b + "/internal/force_flush", method="POST"))
        res["settled"] = cluster.wait_settled()
        res["load_cpu_by_node"], res["load_cpu_s"] = cluster.cpu(), total()
        res["rows_in_storage"] = cluster.rows()
        res["load_mem"] = mem.summary()

        q_start, q_mem = total(), len(mem.rss)
        res["queries"] = {}
        for qt in a.queries or single.QUERY_TYPES:
            c0 = total()
            out = single.client(f"{a.tools}/tsbs_run_queries_victoriametrics", f"--file={a.dataset}/q-{qt}.dat",
                                f"--urls={cluster.base['select']}/select/0/prometheus", "--workers=4", "--print-interval=0")
            m = re.findall(r"min:\s*([\d.]+)ms, med:\s*([\d.]+)ms, mean:\s*([\d.]+)ms, max:\s*([\d.]+)ms", out)[-1]
            res["queries"][qt] = {"cpu_s": round(total() - c0, 2), "med_ms": float(m[1]), "mean_ms": float(m[2]),
                                  "max_ms": float(m[3])}
        res["query_cpu_s"] = round(total() - q_start, 2)
        res["query_mem"] = mem.summary(q_mem)
        hwm = {n: round(single.status_kb(p.pid)["VmHWM"] / 1024, 1) for n, p in cluster.procs.items()}
        res["peak_mem_by_node"] = hwm
        res["peak_mem"] = dict(mem.summary(), vm_hwm_mb=round(sum(hwm.values()), 1))
        res["cpu_by_node"], res["cpu_s"] = cluster.cpu(), total()
    finally:
        mem.stop.set()
        cluster.stop()
    res["storage_settled"] = single.dir_usage(data)

    if not a.no_merge:
        cluster = Cluster(a.bin_dir, data, a.port, log, STORAGES)
        try:
            cluster.storages(lambda b: single.get(b + "/internal/force_merge", method="POST"))
            time.sleep(2)
            res["merge_settled"] = cluster.wait_settled()
            res["force_merge_cpu_s"] = total()
        finally:
            cluster.stop()
        res["storage_merged"] = single.dir_usage(data)
    if not a.keep:
        shutil.rmtree(data)
    return res


if __name__ == "__main__":
    home = os.path.expanduser("~/esmetrics-ref")
    p = argparse.ArgumentParser()
    p.add_argument("--bin-dir", required=True, help="directory with vmstorage, vminsert and vmselect, optionally with the suffix -prod")
    p.add_argument("--name", required=True)
    p.add_argument("--dataset", default=f"{home}/data/cpu-4000-1d")
    p.add_argument("--work", default=f"{home}/work")
    p.add_argument("--tools", default=f"{home}/bin")
    p.add_argument("--port", type=int, default=18600)
    p.add_argument("--queries", nargs="*")
    p.add_argument("--no-merge", action="store_true")
    p.add_argument("--keep", action="store_true")
    a = p.parse_args()
    os.makedirs(a.work, exist_ok=True)
    result = run(a)
    with open(os.path.join(a.work, f"result-{a.name}.json"), "w") as f:
        json.dump(result, f, indent=1)
    print(json.dumps({k: v for k, v in result.items() if not k.startswith("storage_")}, indent=1))
