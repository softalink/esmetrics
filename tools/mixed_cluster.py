#!/usr/bin/env python3
"""Check clusters made of official and Rust programs in every combination.

  mixed_cluster.py <dir with the official vmstorage-prod, vminsert-prod and vmselect-prod> <dir with the Rust ones> [new work dir]

Every cluster has three storage nodes and -replicationFactor=2, and lives through the same events: ingestion for several tenants by several
protocols, queries, the death of a node (kill -9) during ingestion, queries and more ingestion without it, its return, deletes, and a restart
of vminsert right after ingestion. The data of every tenant is compared with what was sent for it, and all the responses with the ones of the
cluster of official programs only. The clusters run one after another at the same ports, since vminsert distributes series by the addresses
of the nodes. All the servers listen on 127.0.0.1 and are stopped by PID. ONLY=<regexp> selects the clusters.
"""
import itertools, json, os, re, socket, sys, tempfile, time, urllib.error, urllib.parse, urllib.request

sys.dont_write_bytecode = True  # keeps the source tree clean
sys.path.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../bench"))
import osproc

DIRS = {"go": os.path.abspath(sys.argv[1]), "rust": os.path.abspath(sys.argv[2])}
WORK = sys.argv[3] if len(sys.argv) > 3 else tempfile.mkdtemp(prefix="mixed-cluster-")
TENANTS = ["0:0", "1:0", "1:2", "4294967295:7"]
MINUTE = 60_000
NOW = int(time.time()) // 60 * MINUTE - 600_000
S, E = NOW / 1000 - 3600, NOW / 1000 + 60


def free_ports(n):
    sockets = [socket.socket() for _ in range(n)]
    for s in sockets:
        s.bind(("127.0.0.1", 0))
    ports = [s.getsockname()[1] for s in sockets]
    for s in sockets:
        s.close()
    return ports


PORTS = free_ports(20)


def http(method, url, data=None, headers={}):
    r = urllib.request.Request(url, data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(r, timeout=60) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


def binary(kind, app):
    return osproc.binary(DIRS[kind], app)


class App:
    def __init__(self, name, exe, port, args, log_dir):
        self.name, self.port, self.url = name, port, f"http://127.0.0.1:{port}"
        self.args, self.log = [exe, f"-httpListenAddr=127.0.0.1:{port}", *args], f"{log_dir}/{name}.log"
        self.start()

    def start(self):
        with open(self.log, "a") as log:
            self.proc = osproc.start(self.args, stdout=log, stderr=log)
        for _ in range(300):
            try:
                if http("GET", self.url + "/health")[0] == 200:
                    return
            except OSError:
                assert self.proc.poll() is None, f"{self.name} has exited, see {self.log}"
                time.sleep(0.1)
        raise RuntimeError(f"{self.name} doesn't start, see {self.log}")

    def stop(self):
        osproc.interrupt(self.proc)
        assert self.proc.wait(60) == 0, f"{self.name} failed with {self.proc.returncode}, see {self.log}"

    def kill(self):
        if self.proc.poll() is None:
            self.proc.kill()
        self.proc.wait()

    def metric(self, name, labels=""):
        page = http("GET", self.url + "/metrics")[1].decode()
        rows = re.findall(rf"^{re.escape(name)}({{.*}})? (\S+)$", page, re.M)
        return sum(float(v) for names, v in rows if labels in names)


class Cluster:
    """`insert`, `select` have the kinds of the levels from the top, `storage` the ones of the nodes."""

    def __init__(self, name, insert, select, storage):
        self.name, self.apps, self.lowest_insert = name, [], None
        self.dir = f"{WORK}/{name}"
        os.makedirs(self.dir)
        ports = iter(PORTS)
        self.nodes, insert_addrs, select_addrs = [], [], []
        for i, kind in enumerate(storage):
            http_port, insert_port, select_port = (next(ports) for _ in range(3))
            insert_addrs.append(f"127.0.0.1:{insert_port}")
            select_addrs.append(f"127.0.0.1:{select_port}")
            self.nodes.append(self.add(f"vmstorage{i}", kind, "vmstorage", http_port, [
                f"-storageDataPath={self.dir}/data{i}", f"-vminsertAddr={insert_addrs[-1]}", f"-vmselectAddr={select_addrs[-1]}",
                "-storage.vminsertConnsShutdownDuration=1s", "-retentionPeriod=1y", "-search.maxUniqueTimeseries=100000"]))
        # The lower levels start first.
        replicated = ["-replicationFactor=2"]
        for level in reversed(range(len(insert))):
            http_port, port = next(ports), next(ports)
            native = [f"-clusternativeListenAddr=127.0.0.1:{port}", "-clusternative.vminsertConnsShutdownDuration=1s"] if level else []
            self.insert = self.add(f"vminsert{level}", insert[level], "vminsert", http_port,
                                   ["-storageNode=" + ",".join(insert_addrs), *replicated, *native])
            self.lowest_insert = self.lowest_insert or self.insert
            insert_addrs, replicated = [f"127.0.0.1:{port}"], []
        replicated = ["-replicationFactor=2"]
        for level in reversed(range(len(select))):
            http_port, port = next(ports), next(ports)
            native = [f"-clusternativeListenAddr=127.0.0.1:{port}"] if level else []
            self.select = self.add(f"vmselect{level}", select[level], "vmselect", http_port, [
                "-storageNode=" + ",".join(select_addrs), "-dedup.minScrapeInterval=1ms", "-search.latencyOffset=0s",
                f"-cacheDataPath={self.dir}/cache{level}", "-search.tenantCacheExpireDuration=0s", *replicated, *native])
            select_addrs, replicated = [f"127.0.0.1:{port}"], []
        self.wait_nodes(len(storage))

    def add(self, name, kind, app, port, args):
        app = App(name, binary(kind, app), port, args, self.dir)
        self.apps.append(app)
        return app

    def wait_nodes(self, count):
        """Waits until vminsert knows how many nodes are available."""
        for _ in range(300):
            if self.lowest_insert.metric("vm_rpc_vmstorage_is_reachable") == count:
                # The nodes for metadata have their own connections.
                return time.sleep(0.5)
            time.sleep(0.1)
        raise RuntimeError(f"{self.name}: vminsert doesn't see {count} nodes")

    def flush(self):
        """Waits until the nodes have got everything, and makes it visible."""
        inserts = [a for a in self.apps if a.name.startswith("vminsert")]
        nodes = [n for n in self.nodes if n.proc.poll() is None]
        last = None
        for _ in range(300):
            pending = sum(a.metric("vm_rpc_rows_pending") for a in inserts)
            rows = [*(a.metric("vm_rpc_rows_sent_total") for a in inserts), *(n.metric("vm_rows_added_to_storage_total") for n in nodes)]
            if pending == 0 and rows == last:
                break
            last = rows
            time.sleep(0.4)
        for n in nodes:
            assert http("POST", n.url + "/internal/force_flush", b"")[0] == 200

    def flush_nodes(self):
        """Like `flush`, but without vminsert."""
        rows, last = [], None
        while rows != last:
            time.sleep(0.5)
            rows, last = [n.metric("vm_rows_added_to_storage_total") for n in self.nodes], rows
        for n in self.nodes:
            assert http("POST", n.url + "/internal/force_flush", b"")[0] == 200

    def kill_all(self):
        for app in self.apps:
            app.kill()


class Model:
    """What was sent for every tenant: the samples by labels."""

    def __init__(self):
        self.series = {}

    def add(self, tenant, labels, samples):
        self.series.setdefault(tenant, {}).setdefault(json.dumps(labels, sort_keys=True), {}).update(samples)

    def delete(self, tenant, **labels):
        for key in list(self.series[tenant]):
            if labels.items() <= json.loads(key).items():
                del self.series[tenant][key]

    def check(self, c, what):
        """Fails if the data differs from the sent one. The rows which vminsert is sending again may arrive a bit later."""
        for attempt in range(10):
            try:
                return self.check_once(c, what)
            except AssertionError:
                if attempt == 9:
                    raise
            time.sleep(1)
            c.flush()

    def check_once(self, c, what):
        url = "/prometheus/api/v1/export?" + urllib.parse.urlencode({"match[]": '{__name__!=""}', "start": S - 10, "end": E})
        for tenant in [*self.series, "77:77"]:
            status, body = http("GET", f"{c.select.url}/select/{tenant}{url}")
            assert status == 200, (c.name, what, tenant, status, body[:500])
            got = {}
            for line in body.decode().splitlines():
                s = json.loads(line)
                samples = got.setdefault(json.dumps(s["metric"], sort_keys=True), {})
                for t, v in zip(s["timestamps"], s["values"]):
                    assert t not in samples, f"{c.name} {what} {tenant}: duplicate sample {s['metric']} {t}"
                    samples[t] = v
            want = {k: v for k, v in self.series.get(tenant, {}).items() if v}
            if got != want:
                missing = [(k, t) for k, v in want.items() for t in v if t not in got.get(k, {})]
                extra = [(k, t) for k, v in got.items() for t in v if t not in want.get(k, {})]
                raise AssertionError(f"{c.name} {what} {tenant}: {len(missing)} samples missing, {len(extra)} unexpected: {missing[:5]} {extra[:5]}")


def ingest(c, model, prefix, series, minutes):
    """Sends new series for all the tenants by several protocols."""
    base = c.insert.url + "/insert"

    def post(path, body, headers={}):
        body = body.encode() if isinstance(body, str) else body
        for _ in range(100):
            status, resp = http("POST", base + path, body, headers)
            if status in (200, 204):
                return
            # vminsert may be restarting its connections.
            assert status == 503, (c.name, path, status, resp)
            time.sleep(0.1)
        raise AssertionError((c.name, path, status, resp))

    times = [NOW - k * MINUTE for k in minutes]
    for i, tenant in enumerate(TENANTS):
        lines = [f"# HELP {prefix}_text Help of {tenant}", f"# TYPE {prefix}_text gauge"]
        for h in range(series + i):
            labels, samples = {"host": f"h{h}", "dc": "a é"}, {t: 1000 * i + h + k / 4 for k, t in enumerate(times)}
            lines += [f'{prefix}_text{{host="h{h}",dc="a é"}} {v} {t}' for t, v in samples.items()]
            model.add(tenant, {"__name__": f"{prefix}_text", **labels}, samples)
        post(f"/{tenant}/prometheus/api/v1/import/prometheus", "\n".join(lines))
        lines = []
        for h in range(series):
            for k, t in enumerate(times):
                lines.append(f"{prefix}_influx,host=h{h} a={i + h},b={k} {t * 1_000_000}")
                model.add(tenant, {"__name__": f"{prefix}_influx_a", "host": f"h{h}"}, {t: i + h})
                model.add(tenant, {"__name__": f"{prefix}_influx_b", "host": f"h{h}"}, {t: k})
        post(f"/{tenant}/influx/write", "\n".join(lines))
        labels = {"__name__": f"{prefix}_json", "x": "y"}
        post(f"/{tenant}/prometheus/api/v1/import", json.dumps({"metric": labels, "values": [i] * len(times), "timestamps": times}))
        model.add(tenant, labels, dict.fromkeys(times, i))
        # The tenant is in the headers.
        account, project = tenant.split(":")
        post("/prometheus/api/v1/import/csv?format=1:label:l,2:metric:" + prefix + "_csv,3:time:unix_ms", f"v,{i + 5},{times[0]}",
             {"AccountID": account, "ProjectID": project})
        model.add(tenant, {"__name__": prefix + "_csv", "l": "v"}, {times[0]: i + 5})
    # The tenants are in the labels.
    lines = []
    for a, p in ((1, 2), (8, 0), (0, 0), (8, 1)):
        for h in range(series):
            lines.append(f'{prefix}_multi{{vm_account_id="{a}",vm_project_id="{p}",n="{h}"}} {a * 100 + p} {times[0]}')
            model.add(f"{a}:{p}", {"__name__": prefix + "_multi", "n": str(h)}, {times[0]: a * 100 + p})
    post("/multitenant/prometheus/api/v1/import/prometheus", "\n".join(lines))


def q(path, **args):
    return path + "?" + urllib.parse.urlencode({k.replace("_match", "match[]"): v for k, v in args.items()})


def queries(prefix):
    return [
        q("query", query=f'{{__name__=~"{prefix}.*"}}', time=NOW / 1000), q("query", query=f"sum({prefix}_text) by (host)", time=NOW / 1000),
        q("query", query=f"sum({prefix}_text) by (vm_account_id, vm_project_id)", time=NOW / 1000),
        q("query", query=f"{prefix}_text[7m]", time=NOW / 1000), q("query", query='count({__name__!=""}) by (__name__)', time=NOW / 1000),
        q("query", query=f'{prefix}_text{{vm_account_id="1"}}', time=NOW / 1000),
        q("query", query=f"{prefix}_text", time=NOW / 1000, extra_label="host=h1"),
        q("query_range", query=f"rate({prefix}_influx_b[5m])", start=S, end=E, step=60),
        q("query_range", query=f"sum(max_over_time({prefix}_text[3m])) by (host)", start=S, end=E, step=30),
        q("series", _match='{host="h1"}', start=S), q("labels", start=S), q("label/host/values", start=S), q("label/__name__/values", start=S),
        q("label/vm_project_id/values", start=S), q("metadata"), q("metadata", metric=f"{prefix}_text", limit=1),
        q("export", _match='{__name__!=""}', start=S), q("export/csv", _match=f"{prefix}_text", format="host,__value__,__timestamp__:unix_ms", start=S),
    ]


# These count every copy, so they are compared only as long as all the nodes were available.
COUNTS = [q("series/count"), q("status/tsdb", topN=10, focusLabel="host", date=time.strftime("%Y-%m-%d", time.gmtime(NOW / 1000)))]
GRAPHITE = ["metrics/find?query=*", "metrics/find?query=*_influx.*", "tags", "tags/host", "tags/findSeries?expr=host=h1",
            f"render?format=json&target=seriesByTag('host=h1')&from={int(S)}&until={int(E)}&storage_step=60s"]


def normalize(path, body):
    text = body.decode(errors="backslashreplace")
    text = re.sub(r'"(executionTimeMsec|lastRequestTimestamp|requestsCount|lastQueryRequestTimestamp)":\s*"?\d+"?', r'"\1":0', text)
    text = re.sub(r"127\.0\.0\.1:\d+", "ADDR", text)
    if path.startswith("export"):
        return sorted(text.splitlines())
    try:
        v = json.loads(text)
    except ValueError:
        return text
    data = v.get("data") if isinstance(v, dict) else v
    for part in (data, data.get("result") if isinstance(data, dict) else None):
        if isinstance(part, list):
            part.sort(key=lambda x: json.dumps(x, sort_keys=True))
    return v


def read_all(c, prefixes, counts=False):
    out = {}
    api = [p for prefix in prefixes for p in queries(prefix)] + (COUNTS if counts else [])
    for tenant in [*TENANTS, "8:1", "5", "multitenant"]:
        # The second round comes from the cache of the results.
        for round_ in range(2):
            for path in api:
                url = f"/select/{tenant}/prometheus/api/v1/{path}&deny_partial_response=1"
                status, body = http("GET", c.select.url + url)
                if tenant == "multitenant" and path.startswith("metadata"):
                    # The metadata of an arbitrary tenant is returned.
                    body = re.sub(rb"Help of [\d:]+", b"Help", body)
                out[f"{url} #{round_}"] = status, normalize(path, body)
        for path in GRAPHITE:
            url = f"/select/{tenant}/graphite/{path}"
            status, body = http("GET", c.select.url + url)
            out[url] = status, normalize(path, body)
    url = f"/admin/tenants?start={S}&end={E}"
    out[url] = http("GET", c.select.url + url)
    return out


def reset_cache(c):
    for app in c.apps:
        if app.name.startswith("vmselect"):
            assert http("POST", app.url + "/internal/resetRollupResultCache", b"")[0] == 200


def run(name, insert, select, storage):
    c = Cluster(name, insert, select, storage)
    model, result = Model(), {}
    try:
        ingest(c, model, "one", 20, range(10))
        c.flush()
        model.check(c, "all nodes")
        result["all nodes"] = read_all(c, ["one"], counts=True)

        # A node dies during the ingestion.
        victim = c.nodes[1]
        for i in range(6):
            ingest(c, model, f"two{i % 2}", 10, [i])
            if i == 2:
                victim.kill()
        c.flush()
        model.check(c, "a node died")
        result["a node died"] = read_all(c, ["one", "two1"])
        c.wait_nodes(2)
        ingest(c, model, "three", 10, range(3))
        c.flush()
        model.check(c, "without a node")
        victim.start()
        c.wait_nodes(3)

        reset_cache(c)
        ingest(c, model, "four", 10, range(3))
        c.flush()
        model.check(c, "the node is back")
        result["the node is back"] = read_all(c, ["one", "four"])

        for tenant, match, deleted in (("1:2", '{host="h1"}', [("1:2", {"host": "h1"})]),
                                       ("multitenant", '{vm_account_id="8",n="3"}', [("8:0", {"n": "3"}), ("8:1", {"n": "3"})])):
            url = f"{c.select.url}/delete/{tenant}/prometheus/api/v1/admin/tsdb/delete_series?" + urllib.parse.urlencode({"match[]": match})
            assert http("POST", url)[0] == 204
            for t, labels in deleted:
                model.delete(t, **labels)
        reset_cache(c)
        model.check(c, "deleted")
        result["deleted"] = read_all(c, ["one"])

        # vminsert sends its buffers before it exits.
        lines = [f'late{{n="{i}"}} {i} {NOW}' for i in range(20_000)]
        assert http("POST", c.insert.url + "/insert/30:1/prometheus/api/v1/import/prometheus", "\n".join(lines).encode())[0] == 204
        for app in [a for a in c.apps if a.name.startswith("vminsert")][::-1]:
            app.stop()
        for i in range(20_000):
            model.add("30:1", {"__name__": "late", "n": str(i)}, {NOW: i})
        c.flush_nodes()
        model.check(c, "vminsert stopped")

        # The other nodes have everything, also what the victim has lost.
        victim.stop()
        model.check(c, "the node is stopped")
        for app in [a for a in c.apps if a.name.startswith("vmselect")][::-1] + [n for n in c.nodes if n is not victim]:
            app.stop()
        return result
    finally:
        c.kill_all()


def compare(name, golden, got):
    diffs = []
    for stage in golden:
        for url, want in golden[stage].items():
            if got[stage][url] != want:
                a, b = str(want), str(got[stage][url])
                i = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
                start = max(i - 150, 0)
                diffs.append(f"{name}: {stage}: {url}\n  official: {a[start:i + 200]}\n  this:     {b[start:i + 200]}")
    return diffs


def clusters():
    storages = {"go": ["go"] * 3, "rust": ["rust"] * 3, "both": ["rust", "go", "rust"]}
    for i, s, (name, storage) in itertools.product(("go", "rust"), ("go", "rust"), storages.items()):
        yield f"insert-{i}.select-{s}.storage-{name}", [i], [s], storage
    for i, s in itertools.product(itertools.product(("go", "rust"), repeat=2), repeat=2):
        if i == s or i == s[::-1]:
            yield f"2-level.insert-{'-'.join(i)}.select-{'-'.join(s)}.storage-both", i, s, storages["both"]


if not os.path.isdir(WORK):
    os.makedirs(WORK)
golden, failed, compared = {}, [], 0
for name, insert, select, storage in clusters():
    golden_name = f"official-{len(insert)}"
    if not re.search(os.environ.get("ONLY", ""), name):
        continue
    if golden_name not in golden:
        golden[golden_name] = run(golden_name, ["go"] * len(insert), ["go"] * len(select), ["go"] * 3)
        print(f"{golden_name}: done", flush=True)
    try:
        got = run(name, insert, select, storage)
    except Exception as e:
        failed.append(name)
        print(f"{name}: FAILED: {type(e).__name__}: {e}", flush=True)
        continue
    diffs = compare(name, golden[golden_name], got)
    n = sum(len(v) for v in got.values())
    compared += n
    print("\n".join(diffs[:10] + [f"{name}: {n} responses compared, {len(diffs)} differences"]), flush=True)
    if diffs:
        failed.append(name)
print(f"{compared} responses compared; {'failed: ' + ', '.join(failed) if failed else 'no differences'}; logs and data are in {WORK}")
sys.exit(1 if failed else 0)
