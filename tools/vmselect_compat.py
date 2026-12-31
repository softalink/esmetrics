#!/usr/bin/env python3
"""Check that the Rust vmselect answers like the official one for the same official vmstorage nodes.

  vmselect_compat.py <dir with vmstorage-prod, vminsert-prod and vmselect-prod> <Rust vmselect> [new work dir]

Both kinds of vmselect are connected to the same storage nodes and get the same requests: for several tenants, for all of them at once,
with unavailable nodes, with replication, with groups of nodes, and with two levels of vmselect in all the combinations.
All the servers listen on 127.0.0.1 and are stopped by PID.
"""
import http.server, json, os, re, signal, socket, subprocess, sys, tempfile, threading, time
import urllib.error, urllib.parse, urllib.request

import own_pages

BIN, RUST = map(os.path.abspath, sys.argv[1:3])
WORK = sys.argv[3] if len(sys.argv) > 3 else tempfile.mkdtemp(prefix="vmselect-compat-")
GO = f"{BIN}/vmselect-prod"
TENANTS = ["0:0", "1:0", "1:2", "4294967295:7"]
NOW = int(time.time()) // 60 * 60 * 1000 - 600_000
MINUTE = 60_000
S, E = NOW / 1000 - 600, NOW / 1000
procs, diffs, compared = [], [], 0


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args):
        return None


OPENER = urllib.request.build_opener(NoRedirect)


def request(method, url, data=None, headers={}):
    """Returns the status, the interesting headers and the body."""
    r = urllib.request.Request(url, data=data, method=method, headers=headers)
    try:
        resp = OPENER.open(r, timeout=60)
    except urllib.error.HTTPError as e:
        resp = e
    with resp:
        keep = {k: resp.headers.get(k) for k in ("Content-Type", "Location", "Access-Control-Allow-Origin", "Cache-Control")}
        return resp.status, keep, resp.read()


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class App:
    def __init__(self, name, exe, http_port, args):
        self.name, self.url = name, f"http://127.0.0.1:{http_port}"
        self.args = [exe, f"-httpListenAddr=127.0.0.1:{http_port}", *args]
        self.start()

    def start(self):
        log = open(f"{WORK}/{self.name}.log", "a")
        self.proc = subprocess.Popen(self.args, stdout=log, stderr=log)
        procs.append(self.proc)
        for _ in range(300):
            try:
                if request("GET", self.url + "/health")[0] == 200:
                    return
            except OSError:
                time.sleep(0.1)
        raise RuntimeError(f"{self.name} doesn't start, see {log.name}")

    def stop(self):
        self.proc.send_signal(signal.SIGINT)
        assert self.proc.wait(60) == 0, f"{self.name} failed with {self.proc.returncode}"

    def get(self, path, method="GET", data=None, headers={}):
        return request(method, self.url + path, data, headers)


class Storage(App):
    def __init__(self, name):
        self.insert, self.select = (f"127.0.0.1:{free_port()}" for _ in range(2))
        super().__init__(name, f"{BIN}/vmstorage-prod", free_port(), [
            f"-storageDataPath={WORK}/{name}", f"-vminsertAddr={self.insert}", f"-vmselectAddr={self.select}",
            "-storage.vminsertConnsShutdownDuration=1s", "-retentionPeriod=1y", "-search.maxUniqueTimeseries=2000"])


def insert(name, nodes, *args):
    app = App(name, f"{BIN}/vminsert-prod", free_port(), ["-storageNode=" + ",".join(n.insert for n in nodes), *args])
    # Rows sent before all the nodes are connected aren't replicated.
    time.sleep(1)
    return app


def select(name, exe, nodes, *args):
    return App(name, exe, free_port(), ["-storageNode=" + ",".join(nodes), f"-cacheDataPath={WORK}/{name}-cache",
                                        "-search.latencyOffset=0s", *args])


def pair(name, nodes, *args):
    return select(name + "-go", GO, nodes, *args), select(name + "-rust", RUST, nodes, *args)


def ingest(ins, nodes):
    for i, tenant in enumerate(TENANTS):
        lines = ["# HELP cpu_system Time of " + tenant, "# TYPE cpu_system counter"]
        for name in ("cpu.user", "cpu_system"):
            for h in range(5 + i):
                lines += [f'{name}{{host="h{h}",dc="a é"}} {1000 * i + 10 * h + k + 0.25} {NOW - k * MINUTE}' for k in range(30)]
        assert ins.get(f"/insert/{tenant}/prometheus/api/v1/import/prometheus", "POST", "\n".join(lines).encode())[0] == 204
    # Labels like the ones of tenants, blocks with many samples, and enough series for several threads.
    lines = [f'own{{vm_account_id="77",a="b"}} 5 {NOW}']
    lines += [f'big{{n="{n}"}} {(i * 7919 + n) % 1000} {NOW - i * 500}' for n in range(3) for i in range(9000)]
    lines += [f'many{{n="{n}"}} {n} {NOW - k * MINUTE}' for n in range(900) for k in range(3)]
    assert ins.get("/insert/1:0/prometheus/api/v1/import/prometheus", "POST", "\n".join(lines).encode())[0] == 204
    # Series updates, whose blocks are on other nodes than the ones of the series.
    for tenant in ("1:0", "1:2"):
        lines = [f'upd{{n="{n}"}} {n} {NOW - k * MINUTE}' for n in range(20) for k in range(10)]
        lines += [f'upd{{n="{n}",rev="{rev}"}} {rev} {NOW - k * MINUTE}' for n in range(10) for rev in (9, 10, -1) for k in range(abs(rev) % 7, 6)]
        lines += [f'upd{{n="none",rev="1"}} 1 {NOW}']
        lines += [f'updbad{{rev="x"}} 1 {NOW}'] if tenant == "1:0" else []
        assert ins.get(f"/insert/{tenant}/prometheus/api/v1/import/prometheus", "POST", "\n".join(lines).encode())[0] == 204
    time.sleep(3)
    for n in nodes:
        assert n.get("/internal/force_flush", "POST", b"")[0] == 200


def q(path, **args):
    args = {k.replace("_match", "match[]"): v for k, v in args.items()}
    return path + "?" + urllib.parse.urlencode(args, doseq=True)


API = [
    q("query", query='{__name__=~"cpu.*"}', time=E, nocache=1), q("query", query="sum(cpu_system) by (host)", time=E),
    q("query", query="cpu_system[5m]", time=E), q("query", query="cpu_system[5m:1m]", time=E), q("query", query="1+1", time=E),
    q("query", query="sum(cpu_system) by (vm_account_id, vm_project_id)", time=E), q("query", query="absent(nothing)", time=E),
    q("query", query='cpu_system{vm_account_id="1"}', time=E),
    q("query", query='cpu_system{vm_account_id=~"1|4.+",vm_project_id!="2"}', time=E),
    q("query", query='{__graphite__="cpu.*"}', time=E), q("query", query='foo{bar=~"("}', time=E), q("query", query="own", time=E),
    q("query", query="count(many) + count(many offset 1m)", time=E), q("query", query="many", time=E, limit=3), q("query", time=E),
    q("query", query="cpu_system", time=E, extra_label="host=h1"),
    q("query", query="cpu_system", time=E, extra_filters='{vm_project_id="2"}'),
    q("query", query="cpu_system", time=E, extra_label="vm_account_id=1"), q("query", query="sum_over_time(cpu_system[4h])", time=E),
    q("query_range", query="rate(cpu_system[5m])", start=S, end=E, step=60), q("query_range", query="sum(big)", start=S, end=E, step=7),
    q("query_range", query="max({host!=''}) by (__name__)", start=S, end=E, step=60, nocache=1),
    q("query_range", query="quantile_over_time(0.9, big[1m])", start=S, end=E, step=60),
    q("query_range", query="1", start=E, end=S, step="x"), q("query_range", query="sum(cpu_system) / count(cpu_system)", start=S, end=E, step=1),
    q("query_range", query="x", start=1, end=E, step=1),
    q("query", query="upd", time=E, merge_latest_label="rev"), q("query", query="upd", time=E),
    q("query", query="sum_over_time(upd[8m])", time=E, merge_latest_label="rev"), q("query", query="upd[8m]", time=E, merge_latest_label="rev"),
    q("query", query="upd[8m:1m]", time=E, merge_latest_label="rev"),
    q("query", query="count(upd) by (n, vm_project_id)", time=E, merge_latest_label="rev"),
    q("query_range", query="sum(upd) by (n)", start=S, end=E, step=60, merge_latest_label="rev"),
    q("query_range", query="sum(upd) by (n)", start=S, end=E, step=60),
    q("series", _match='{host="h1"}', start=S), q("series", _match="cpu_system", start=S), q("series"),
    q("series", _match='cpu_system{vm_account_id="1"}', start=S), q("labels", start=S),
    q("labels", _match="own", start=S), q("label/host/values", start=S), q("label/__name__/values", start=S), q("label/no/values"),
    q("label/vm_account_id/values", start=S), q("label/vm_project_id/values", start=S, _match='{vm_account_id="1"}'),
    q("label/host/values", start=S, limit="x"), q("series/count"), q("metadata", metric="cpu_system"),
    q("status/tsdb", topN=5, focusLabel="host", date=time.strftime("%Y-%m-%d", time.gmtime(E))), q("status/tsdb", topN="x"),
    q("export", _match='{__name__!=""}', start=S), q("export", _match="big", reduce_mem_usage=1, start=S),
    q("export", _match="cpu_system{vm_account_id='1'}", start=S), q("export", _match="big", format="prometheus", max_rows_per_line=100),
    q("export", _match="cpu_system", format="promapi", start=S), q("export"),
    q("export/csv", _match="cpu_system", format="host,__value__,__timestamp__:unix_ms", start=S), q("export/csv", _match="cpu_system"),
    q("export/csv", _match="cpu_system", format="host,__value__", reduce_mem_usage=1), q("export/native", _match="cpu_system", start=S),
    q("status/metric_names_stats", limit=1000), q("status/metric_names_stats", match_pattern="cpu"), q("status/metric_names_stats", limit="x"),
    q("status/buildinfo"), q("rules"), q("alerts"), q("notifiers"), q("query_exemplars"), q("status/active_queries"), q("unknown"),
]
OTHER = [
    "prometheus/federate?" + urllib.parse.urlencode({"match[]": "cpu_system", "start": S, "end": E}), "prometheus/-/healthy", "prometheus/-/ready",
    "graphite/metrics/find?query=*", "graphite/metrics/find?query=cpu.*", "graphite/metrics/find?query=cpu.*&format=completer",
    "graphite/metrics/find", "graphite/metrics/expand?query=cpu.*", "graphite/metrics/index.json", "graphite/tags", "graphite/tags/host",
    "graphite/tags/host?filter=h1&limit=1", "graphite/tags/findSeries?expr=host=h1", "graphite/tags/autoComplete/tags?tagPrefix=h",
    "graphite/tags/autoComplete/values?tag=host&valuePrefix=h&limit=2", "graphite/tags/autoComplete/values?tag=host&expr=name=cpu_system",
    "graphite/tags/tagSeries?path=a", "graphite/tags/tagMultiSeries?path=a",
    f"graphite/render?format=json&target=sumSeries(cpu.*)&from={int(S)}&until={int(E)}&storage_step=60s", "graphite/render?format=x",
    f"graphite/render?format=json&target=seriesByTag('host=h1')&from={int(S)}&until={int(E)}&storage_step=60s",
    "graphite/functions", "graphite/functions/sum", "graphite/functions/x", "", "vmui", "vmui?a=b", "graph", "prometheus/graph?x=1",
    "prometheus/vmui", "vmui/", "prometheus/vmui/", "graph/", "vmui/config.json", "vmui/timezone", "vmui/custom-dashboards", "vmui/robots.txt",
    "vmui/missing", "vmui/assets/", "static/css/bootstrap.min.css", "prometheus/static/css/bootstrap.min.css", "static/", "static/css", "static/x",
    "prometheus/vmalert", "prometheus/vmalert/x", "vmalert", "api/v1/rules", "prometheus/rules", "expand-with-exprs?query=WITH(x=a)x&format=json",
    "prometheus/expand-with-exprs", "prettify-query?query=a%2Bb", "prometheus/prettify-query?query=a(", "metric-relabel-debug",
    "target-relabel-debug", "unknown", "prometheus", "prometheus/", "graphite", "graphite/", "graphite/x", "prometheus/graphite/render",
]
GLOBAL = [
    "/", "/api/v1/status/active_queries", "/admin/tenants", f"/admin/tenants?start={S}&end={E}", "/admin/tenants?start=1&end=2",
    "/admin/tenants?start=x", "/select", "/select/", "/select/a:b/prometheus/api/v1/query?query=1", "/select/1:2:3/prometheus/api/v1/labels",
    "/insert/0/prometheus/x", "/foo", "/foo/bar/baz", "/select/99999999999/vmui/", "/delete/0/prometheus/x",
    "/delete/0/prometheus/api/v1/admin/tsdb/delete_series?match[]=nothing", "/internal/resetRollupResultCache",
    "/admin/api/v1/admin/status/metric_names_stats/reset", "/select/0/prometheus/api/v1/admin/tsdb/delete_series",
    "/select//0//prometheus//api/v1/labels", "/api/v1/query?query=1",
]


def normalize(path, resp):
    status, headers, body = resp
    text = own_pages.mask(body).decode(errors="backslashreplace")
    text = re.sub(r'"(executionTimeMsec|lastRequestTimestamp|lastQueryRequestTimestamp|requestsCount)":\s*"?\d+"?', r'"\1":0', text)
    text = re.sub(r"127\.0\.0\.1:\d+", "ADDR", text)
    # Go collects the tenants from a map.
    text = re.sub(r"tenants=\[(.*?)\]", lambda m: "tenants=" + str(sorted(re.findall(r"\{.*?\}", m[1]))), text)
    text = re.sub(r"\.\.\d{4}-\d\d-\d\dT[0-9:.]+Z\]", "..NOW]", text)
    # The build has another version.
    text = re.sub(r'"version":"[^"]*esmetrics[^"]*"|"version":"v?1\.159[^"]*"', '"version":"V"', text)
    text = re.sub(r"Version .*?<br>", "Version V<br>", text)
    if "native" in path:
        text = str(len(body))
    elif ("/export" in path and "promapi" not in path) or "/federate" in path:
        text = "\n".join(sorted(text.splitlines()))
    if text[:1] in ("{", "["):
        try:
            v = json.loads(text)
        except ValueError:
            return status, headers, text
        # The order of these is arbitrary in Go.
        if isinstance(v, dict) and re.search(r"/(series|query|query_range|export)\?", path):
            data = v.get("data")
            for part in (data, data.get("result") if isinstance(data, dict) else None):
                if isinstance(part, list):
                    part.sort(key=lambda x: json.dumps(x, sort_keys=True))
        # The number of requests differs, so the order does, too.
        if "/metric_names_stats" in path and "records" in v:
            v["records"].sort(key=lambda r: r["metricName"])
        return status, headers, v
    return status, headers, text


def difference(go, rust):
    """The place where the responses start to differ."""
    a, b = str(go), str(rust)
    i = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), min(len(a), len(b)))
    start = max(i - 150, 0)
    return f"  Go:   {a[start:i + 300]}\n  Rust: {b[start:i + 300]}"


def reset_caches(*apps):
    for app in apps:
        assert app.get("/internal/resetRollupResultCache", "POST", b"")[0] == 200


def compare(what, a, b, requests):
    global compared
    for path, headers in requests:
        method, target = ("POST", path[5:]) if path.startswith("POST ") else ("GET", path)
        data = b"" if method == "POST" else None
        go = normalize(target, a.get(target, method, data, headers))
        rust = normalize(target, b.get(target, method, data, headers))
        compared += 1
        if go != rust:
            diffs.append(f"{what} {method} {target} {headers or ''}\n{difference(go, rust)}")


def requests(tenants, api=API, other=OTHER, extra=""):
    def add(url):
        return url + (("&" if "?" in url else "?") + extra if extra else "")
    paths = [f"/select/{t}/prometheus/api/v1/{p}" for t in tenants for p in api] + [f"/select/{t}/{p}" for t in tenants for p in other]
    return [(add(p), {}) for p in paths]


def metric_names(app):
    page = app.get("/metrics")[2].decode()
    page = re.sub(r"127\.0\.0\.1:\d+", "ADDR", page).replace("-go-cache", "-cache").replace("-rust-cache", "-cache")
    # Go reads it before the directory is created.
    page = re.sub(r'fs_type="[^"]*"', "", page)
    names = {line.rsplit(" ", 1)[0] for line in page.splitlines() if line and line[0] != "#"}
    # The limit on connections exists only in the port.
    names -= {f'vm_rejected_conns_total{{reason="{r}"}}' for r in ("cannot_start_thread", "too_many_conns")}
    ignored = ("go_", "process_", "vm_app_version", "flag{", "vm_log_messages_total")
    return {n for n in names if "vmrange=" not in n and not n.startswith(ignored)}


class FakeVmalert(http.server.BaseHTTPRequestHandler):
    """Tells what it got."""

    def do_GET(self):
        body = json.dumps({"path": self.path, "headers": {k: self.headers.get(k) for k in ("X-A", "Authorization")}}).encode()
        self.send_response(203)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(body)

    do_POST = do_GET

    def log_message(self, *args):
        pass


def compare_vmalert(nodes):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FakeVmalert)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    go, rust = pair("vmalert", nodes, f"-vmalert.proxyURL=http://127.0.0.1:{server.server_address[1]}/base")
    paths = ["prometheus/api/v1/rules?a=b", "prometheus/rules", "prometheus/api/v1/alerts", "prometheus/api/v1/notifiers", "prometheus/vmalert",
             "prometheus/vmalert/", "prometheus/vmalert/api/v1/rule?x=1", "vmalert/x", "prometheus/alerts", "api/v1/rules"]
    compare("vmalert", go, rust, [(f"/select/{t}/{p}", {"X-A": "b"}) for t in ("1:2", "multitenant") for p in paths])
    server.shutdown()


def compare_top_queries(nodes):
    """The durations differ, so only the queries with their tenants and counts are compared."""
    apps = pair("top", nodes, "-search.queryStats.minQueryDuration=0s", "-search.queryStats.minQueryMemoryUsage=0")
    for app in apps:
        for i, tenant in enumerate([*TENANTS, "multitenant"]):
            for _ in range(i + 1):
                for query in (f"q{i}", "cpu_system"):
                    path = f"/select/{tenant}/prometheus/api/v1/query?" + urllib.parse.urlencode({"query": query, "time": E})
                    assert app.get(path)[0] == 200

    def top(app, prefix):
        status, headers, body = app.get(prefix + "/api/v1/status/top_queries?topN=100&maxLifetime=1h")
        lists = {k: v for k, v in json.loads(body).items() if isinstance(v, list)}
        for name, items in lists.items():
            for item in items:
                for k in ("avgDurationSeconds", "sumDurationSeconds", "avgMemoryBytes"):
                    assert item.pop(k, 0) >= 0
                # Go shows the tenant of an older query for the multi-tenant ones.
                if item.get("multiTenant"):
                    item["accountID"] = item["projectID"] = 0
            lists[name] = sorted(json.dumps(item, sort_keys=True) for item in items)
        return status, headers, lists

    global compared
    for prefix in ["", *(f"/select/{t}/prometheus" for t in [*TENANTS, "5", "multitenant"])]:
        go, rust = (top(app, prefix) for app in apps)
        compared += 1
        if go != rust:
            diffs.append(f"top queries {prefix}\n{difference(go, rust)}")
    assert len(top(apps[1], "/select/1:0/prometheus")[2]["topByCount"]) == 2


def compare_levels(nodes):
    golden = None
    for a in (GO, RUST):
        for b in (GO, RUST):
            port = free_port()
            tag = f"level-{'go' if a == GO else 'rust'}-{'go' if b == GO else 'rust'}"
            select(tag + "-lower", b, nodes, f"-clusternativeListenAddr=127.0.0.1:{port}")
            upper = select(tag + "-upper", a, [f"127.0.0.1:{port}"])
            if golden is None:
                golden = upper
            else:
                reset_caches(golden)
                compare(tag, golden, upper, requests(["0:0", "1:0", "multitenant"]) + [(p, {}) for p in GLOBAL[:6]])


def compare_deletes(go, rust, stable):
    """Series deleted through one kind of vmselect must be gone for the other one."""
    deletes = ((rust, "1:2", '{host="h1"}'), (go, "1:2", '{host="h2"}'), (rust, "multitenant", '{vm_account_id="4294967295",host="h0"}'))
    for app, tenant, match in deletes:
        path = f"/delete/{tenant}/prometheus/api/v1/admin/tsdb/delete_series?" + urllib.parse.urlencode({"match[]": match})
        got = app.get(path, "POST", b"")
        assert got[0] == 204, got
        reset_caches(go, rust)
        compare("deleted", go, rust, requests(["1:0", "1:2", "4294967295:7", "multitenant"], stable, []))
    got = json.loads(rust.get(f"/select/1:2/prometheus/api/v1/label/host/values?start={S}")[2])["data"]
    assert got == [f"h{i}" for i in range(7) if i not in (1, 2)], got
    bad = "POST /delete/1:0/prometheus/api/v1/admin/tsdb/delete_series"
    compare("bad deletes", go, rust, [(bad + "?match[]={", {}), (bad, {})])


def main():
    os.makedirs(WORK, exist_ok=True)
    s1, s2 = Storage("s1"), Storage("s2")
    ingest(insert("insert", [s1, s2]), [s1, s2])
    nodes = [s1.select, s2.select]
    everyone = [*TENANTS, "5", "multitenant"]

    go, rust = pair("plain", nodes)
    for _ in range(2):  # The second round comes from the caches.
        compare("plain", go, rust, requests(everyone))
    # Not in API: with a node down and partial responses denied, both nodes fail. The port returns the error of the thread which is first, and
    # on a busy host this isn't always the refused connection as in Go.
    compare("bad update", go, rust, requests(["1:0", "multitenant"], [q("query", query="updbad", time=E, merge_latest_label="rev")], []))
    compare("global", go, rust, [(p, {}) for p in GLOBAL])
    headers = [{"AccountID": "1"}, {"AccountID": "1", "ProjectID": "2"}, {"AccountID": "multitenant"}, {"AccountID": "x"}, {}]
    paths = [f"/select/prometheus/api/v1/labels?start={S}", "/select/prometheus/api/v1/series/count", "/select/graphite/tags",
             "/select/vmui/config.json", "/select/static/css", "/select/1:2/prometheus/api/v1/series/count"]
    compare("headers", go, rust, [(p, h) for p in paths for h in headers])
    names_go, names_rust = metric_names(go), metric_names(rust)
    diffs.extend(f"metrics: only Go: {n}" for n in sorted(names_go - names_rust))
    diffs.extend(f"metrics: only Rust: {n}" for n in sorted(names_rust - names_go))
    compare_levels(nodes)
    compare_vmalert(nodes)
    compare_top_queries(nodes)

    # Every sample is on both nodes, and the queries work with any of them.
    r1, r2 = Storage("r1"), Storage("r2")
    ingest(insert("insert-r", [r1, r2], "-replicationFactor=2"), [r1, r2])
    replicated = [r1.select, r2.select]
    dedup = "-dedup.minScrapeInterval=1ms"
    rep = pair("replicated", replicated, "-replicationFactor=2", dedup)
    skip = pair("skip", replicated, "-replicationFactor=2", dedup, "-search.skipSlowReplicas")
    groups = pair("groups", [f"a/{r1.select}", f"b/{r2.select}"], "-globalReplicationFactor=2", dedup)
    # The number of copies depends on which nodes answer first.
    stable = [p for p in API if not re.match(r"series/count|status/tsdb|status/metric", p)]
    # Blocks which aren't deduplicated may come from the slow replica before it's skipped.
    deduplicated = [p for p in stable if not re.match(r"export/native|.*reduce_mem_usage", p)]
    compare("replicated", *rep, requests(["1:0", "multitenant"]))
    compare("skip slow", *skip, requests(["1:0", "multitenant"], deduplicated))
    compare("no deduplication", *pair("nodup", replicated), requests(["1:0"], [p for p in API if "big" in p or "cpu" in p], []))

    deny = pair("deny", nodes, "-search.denyPartialResponse")
    s2.stop()
    time.sleep(1.5)
    graphite = [p for p in OTHER if p.startswith("graphite")] + ["prometheus/federate?match[]=cpu_system"]
    uncached = [p + "&nocache=1" if p.startswith("query") else p for p in API]
    compare("partial", go, rust, requests(everyone, uncached, graphite) + [("/admin/tenants", {})])
    compare("deny flag", *deny, requests(["1:0"], uncached, graphite))
    compare("deny arg", go, rust, requests(["1:0", "multitenant"], uncached, graphite, "deny_partial_response=1"))
    r2.stop()
    time.sleep(1.5)
    for name, p in (("replica down", rep), ("skip, replica down", skip), ("group down", groups)):
        compare(name, *p, requests(["1:0", "multitenant"], stable, graphite, "deny_partial_response=1"))
    s2.start()
    r2.start()
    time.sleep(2.5)
    compare("back", go, rust, requests(["1:2", "multitenant"], stable, graphite))
    compare_deletes(go, rust, stable)
    for app in (go, rust):
        app.stop()


try:
    main()
finally:
    for p in procs:
        if p.poll() is None:
            p.kill()
            p.wait()
print("\n".join(diffs))
print(f"{compared} responses compared, {len(diffs)} differences; logs and data are in {WORK}")
sys.exit(1 if diffs else 0)
