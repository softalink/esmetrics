#!/usr/bin/env python3
"""Compare the exports and the responses to all the TSBS queries of two clusters, Go and Rust, byte for byte.

Each cluster is the one of bench/run_cluster.py: one vminsert, two vmstorage and one vmselect. See compare_responses.py, whose comparison this uses.
"""
import argparse, os, shutil, sys, tempfile, threading, time

sys.dont_write_bytecode = True  # keeps the source tree clean
sys.path.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../bench"))
import compare_responses as single
import run_cluster
from upstream import VERSION


class Server(single.Server):
    """A cluster which gets the requests of a single-node server for tenant 0."""

    def __init__(self, name, bin_dir, work, port):
        self.name, self.local, data = name, threading.local(), os.path.join(work, f"data-{name}")
        os.makedirs(data)
        self.cluster = run_cluster.Cluster(bin_dir, data, port, open(os.path.join(work, f"{name}.log"), "w"))
        self.addr = {"http": self.cluster.base["select"].removeprefix("http://")}

    def write_url(self):
        return self.cluster.base["insert"] + "/insert/0/influx/write"

    def request(self, path, *args, **kwargs):
        return super().request("/select/0/prometheus" + path, *args, **kwargs)

    def flush(self):
        time.sleep(2)  # vminsert sends its buffers to the storage nodes within a second
        self.cluster.storages(lambda b: run_cluster.single.get(b + "/internal/force_flush", method="POST"))

    def stop(self):
        self.cluster.stop()
        return sum(p.returncode != 0 for p in self.cluster.procs.values())


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--go", default=f"{single.HOME}/release/victoria-metrics-linux-amd64-{VERSION}-cluster")
    p.add_argument("--rust", required=True, help="directory with vminsert, vmselect and vmstorage")
    p.add_argument("--dataset", default=f"{single.HOME}/data/cpu-100-1d")
    p.add_argument("--tools", default=f"{single.HOME}/bin")
    p.add_argument("--work", help="parent of the temporary directory (default: the system one)")
    p.add_argument("--max-queries", type=int, default=1000, help="per TSBS query type")
    a = p.parse_args()
    work = tempfile.mkdtemp(prefix="compare-cluster-", dir=a.work)
    report, servers = single.Report(work), []
    try:
        servers = [Server("go", a.go, work, 18600)]
        servers.append(Server("rust", a.rust, work, 18700))
        pair = single.Pair(*servers, report)
        single.run_tsbs(pair, a)
        print("rows:", *(int(s.cluster.rows()) for s in servers))
    finally:
        codes = [s.stop() for s in servers]
    print("processes with a non-zero exit code:", codes)
    result = report.finish() or int(any(codes))
    if result:
        print(f"see {work}")
    else:
        shutil.rmtree(work)
    return result


if __name__ == "__main__":
    sys.exit(main())
