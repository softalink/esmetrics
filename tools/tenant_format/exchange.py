#!/usr/bin/env python3
"""Pass data dirs with several tenants between the official Go cluster binaries and the Rust storage.

  exchange.py <dir with vmstorage-prod, vminsert-prod and vmselect-prod> <Rust example `exchange`> [work dir]

Every step changes the data dir on one side: it adds rows of old and new series and deletes the series of a single
tenant. Both sides then read the dir after a restart. The expected data is computed here, so the sides aren't only
compared with each other.
"""
import atexit, json, os, re, shutil, subprocess, sys, tempfile, time, urllib.parse, urllib.request

BIN, RUST = sys.argv[1], sys.argv[2]
WORK = sys.argv[3] if len(sys.argv) > 3 else tempfile.mkdtemp(prefix="tenant-exchange-")
os.makedirs(WORK, exist_ok=True)
TENANTS = [(0, 0), (0, 1), (1, 0), (16843009, 4294967295), (7, 2)]
NOW = int(time.time()) * 1000
DAY = 24 * 3600 * 1000


def post(url, data=b"", timeout=60):
    with urllib.request.urlopen(urllib.request.Request(url, data=data, method="POST"), timeout=timeout) as r:
        return r.read().decode()


def get(url, **args):
    with urllib.request.urlopen(url + "?" + urllib.parse.urlencode(args), timeout=60) as r:
        return r.read().decode()


def model_rows(step, tenants=TENANTS):
    """The names are the same for all the tenants, but the number of series and the values differ."""
    rows = []
    for i, tenant in enumerate(tenants):
        for host in range(2 + 3 * i):
            for group in ("cpu.user", "cpu.system"):
                for age in (0, 1, 40):
                    ts = NOW - age * DAY - 1000 * (10 - step)
                    labels = {"__name__": group, "host": f"h{host}", "special": "a\x01\x02 é"}
                    rows.append([*tenant, labels, ts, 100.0 * step + i + host / 8])
    return rows


class Model:
    def __init__(self):
        self.series = {}

    def add(self, rows):
        for a, p, labels, ts, value in rows:
            key = json.dumps(labels, sort_keys=True)
            self.series.setdefault((a, p), {}).setdefault(key, {})[ts] = value

    def delete(self, tenant, host):
        series = self.series[tenant]
        n = len(series)
        self.series[tenant] = {k: v for k, v in series.items() if json.loads(k)["host"] != host}
        assert len(self.series[tenant]) < n

    def samples(self, tenant):
        return {k: sorted([ts, v] for ts, v in s.items()) for k, s in self.series[tenant].items()}


class Go:
    """vmstorage, vminsert and vmselect over the given data dir."""

    def __init__(self, data, name, flags):
        self.log_path = f"{WORK}/{name}.log"
        self.log = open(self.log_path, "w")
        self.procs = []
        self.run("vmstorage-prod", 19482, f"-storageDataPath={data}", "-retentionPeriod=100y",
                 "-vminsertAddr=127.0.0.1:19400", "-vmselectAddr=127.0.0.1:19401", *flags)
        self.run("vminsert-prod", 19480, "-storageNode=127.0.0.1:19400")
        self.run("vmselect-prod", 19481, "-storageNode=127.0.0.1:19401", "-search.disableCache",
                 "-search.tenantCacheExpireDuration=1ms")

    def run(self, name, port, *args):
        cmd = [f"{BIN}/{name}", f"-httpListenAddr=127.0.0.1:{port}", *args]
        self.procs.append(subprocess.Popen(cmd, stdout=self.log, stderr=self.log, cwd=WORK))
        # It does nothing after the exit of the process.
        atexit.register(self.procs[-1].kill)
        for _ in range(100):
            assert self.procs[-1].poll() is None, f"{name} has exited, see {self.log_path}"
            try:
                return get(f"http://127.0.0.1:{port}/health")
            except OSError:
                time.sleep(0.1)
        raise SystemExit(f"{name} doesn't start")

    def add(self, rows):
        by_tenant = {}
        for a, p, labels, ts, value in rows:
            line = json.dumps({"metric": labels, "values": [value], "timestamps": [ts]})
            by_tenant.setdefault(f"{a}:{p}", []).append(line)
        for tenant, lines in by_tenant.items():
            post(f"http://127.0.0.1:19480/insert/{tenant}/prometheus/api/v1/import", "\n".join(lines).encode())
        time.sleep(2)
        self.flush()

    def flush(self):
        post("http://127.0.0.1:19482/internal/force_flush")

    def new_series(self):
        text = get("http://127.0.0.1:19482/metrics")
        return int(re.search(r"^vm_new_timeseries_created_total (\d+)$", text, re.M)[1])

    def delete(self, tenant, host):
        query = urllib.parse.urlencode({"match[]": f'{{host="{host}"}}'})
        a, p = tenant
        post(f"http://127.0.0.1:19481/delete/{a}:{p}/prometheus/api/v1/admin/tsdb/delete_series?{query}")

    def dump(self):
        base = "http://127.0.0.1:19481"
        start, end = (NOW - 300 * DAY) / 1000, NOW / 1000
        result = {}
        for tenant in json.loads(get(f"{base}/admin/tenants", start=start, end=end))["data"]:
            api = f"{base}/select/{tenant}/prometheus/api/v1"
            samples = {}
            for line in get(f"{api}/export", **{"match[]": '{__name__!=""}'}, start=start, end=end).splitlines():
                item = json.loads(line)
                key = json.dumps(item["metric"], sort_keys=True)
                samples.setdefault(key, []).extend(map(list, zip(item["timestamps"], item["values"])))
            stats = json.loads(get(f"{api}/status/metric_names_stats"))
            result[tenant] = {
                "samples": {k: sorted(v) for k, v in samples.items()},
                "label_names": json.loads(get(f"{api}/labels", start=start, end=end))["data"],
                "hosts": sorted(json.loads(get(f"{api}/label/host/values", start=start, end=end))["data"]),
                "series_today": json.loads(get(f"{api}/status/tsdb"))["data"]["totalSeries"],
                "requests": {r["metricName"]: r["queryRequestsCount"] for r in stats["records"]},
            }
        return result

    def close(self):
        for p in reversed(self.procs):
            p.terminate()
            assert p.wait(60) == 0
        self.log.close()
        return check_log(self.log_path)


def check_log(path):
    """Returns the ignored files. Only the cache of TSIDs by name has its own format in the port."""
    bad = [line for line in open(path, errors="replace") if re.search("discarding|invalid cache|\tpanic\t|FATAL|corrupt", line)]
    unexpected = [line for line in bad if "metricName_tsid" not in line]
    assert not unexpected, unexpected
    return len(bad)


def rust(data, name, *args):
    env = dict(os.environ, DISABLE_PER_DAY_INDEX=str(data.endswith("-global")).lower())
    p = subprocess.run([RUST, data, *args], capture_output=True, text=True, env=env)
    with open(f"{WORK}/{name}.log", "w") as f:
        f.write(p.stderr)
    out = [line for line in p.stdout.splitlines() if line.startswith("{")]
    assert p.returncode == 0 and out, p.stderr[-3000:]
    logs = p.stderr + p.stdout
    with open(f"{WORK}/{name}.log", "w") as f:
        f.write("\n".join(line for line in logs.splitlines() if not line.startswith("{")))
    check_log(f"{WORK}/{name}.log")
    return json.loads(out[-1])


def check(side, dump, model, is_rust):
    assert sorted(dump) == sorted(f"{a}:{p}" for a, p in TENANTS), sorted(dump)
    n = 0
    for a, p in TENANTS:
        got, want = dump[f"{a}:{p}"], model.samples((a, p))
        got_samples = got["samples"]
        if is_rust:
            got_samples = {json.dumps(json.loads(k), sort_keys=True): v for k, v in got_samples.items()}
        assert got_samples == want, (side, a, p, len(got_samples), len(want))
        assert sorted(got["label_names"]) == ["__name__", "host", "special"], got["label_names"]
        assert got["hosts"] == sorted({json.loads(k)["host"] for k in want}), (side, a, p, got["hosts"])
        assert got["series_today"] == len(want), (side, a, p, got["series_today"], len(want))
        n += sum(map(len, want.values()))
    print(f"ok {side}: {len(dump)} tenants, {n} samples", flush=True)


def requests(dump):
    return {tenant: d["requests"] for tenant, d in dump.items()}


def exchange(first, index):
    data = f"{WORK}/data-{first}-first-{index}"
    flags = ["-disablePerDayIndex"] if index == "global" else []
    shutil.rmtree(data, ignore_errors=True)
    model = Model()
    side = first
    for step in range(4):
        name = f"{index}-{first}-first-{step}-{side}"
        rows = model_rows(step)
        # Every step adds a new series to a single tenant.
        extra = {"__name__": f"extra.{step}", "host": "extra", "special": "x"}
        rows.append([*TENANTS[step], extra, NOW - 1000, 0.5])
        tenant, host = TENANTS[(step + 1) % 5], f"h{step % 2}"
        known = {(t, k) for t, series in model.series.items() for k in series}
        added = {((a, p), json.dumps(labels, sort_keys=True)) for a, p, labels, _, _ in rows}
        if side == "go":
            go = Go(data, name, flags)
            go.add(rows)
            new = go.new_series()
            model.add(rows)
            check(f"{name}: read by Go after writing", go.dump(), model, False)
            go.delete(tenant, host)
            model.delete(tenant, host)
            dump = go.dump()
            check(f"{name}: read by Go after deleting", dump, model, False)
            ignored = go.close()
        else:
            new = rust(data, name + "-add", "add", _write(rows))["new_series"]
            model.add(rows)
            check(f"{name}: read by Rust after writing", rust(data, name + "-dump1", "dump"), model, True)
            assert rust(data, name + "-delete", "delete", *map(str, tenant), "host", host)["deleted"] == 2
            model.delete(tenant, host)
            dump = rust(data, name + "-dump2", "dump")
            check(f"{name}: read by Rust after deleting", dump, model, True)
            ignored = 0
        # The other series must be found in the index.
        assert new == len(added - known), (name, new, len(added - known))
        # The other side reads the same data. The counts of requests are taken over too.
        if side == "go":
            other = rust(data, name + "-other", "dump")
            check(f"{name}: read by Rust", other, model, True)
            if int(time.time()) // 3600 == NOW // 3600000 == (NOW - 10000) // 3600000:
                # The set may also contain the ids of deleted series.
                for (a, p), series in model.series.items():
                    n = other[f"{a}:{p}"]["hour_ids"]
                    assert n >= len(series), (name, a, p, n, len(series))
                    hour_checks.append(n)
        else:
            go = Go(data, name + "-other", flags)
            other = go.dump()
            check(f"{name}: read by Go", other, model, False)
            ignored = go.close()
        before, after = requests(dump), requests(other)
        assert before.keys() == after.keys()
        for t in before:
            assert before[t].keys() == after[t].keys(), (name, t)
            assert all(after[t][m] >= before[t][m] for m in before[t]), (name, t, before[t], after[t])
        assert any(n > 0 for d in before.values() for n in d.values())
        print(f"ok {name}: {new} new series, {ignored} caches of another format ignored by Go", flush=True)
        side = "rust" if side == "go" else "go"


def _write(rows):
    path = f"{WORK}/rows.json"
    with open(path, "w") as f:
        json.dump(rows, f)
    return path


hour_checks = []
for index in ("per-day", "global"):
    exchange("go", index)
    exchange("rust", index)
print(f"ok: {len(hour_checks)} sets of ids for the current hour written by Go were read")
print("OK, the logs and the data are in", WORK)
