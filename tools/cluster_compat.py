#!/usr/bin/env python3
"""Check that the official vminsert and vmselect work with the Rust vmstorage as with the official one.

  cluster_compat.py <dir with vmstorage-prod, vminsert-prod and vmselect-prod> <Rust vmstorage> [work dir]

The same requests go through the official vminsert and vmselect to both kinds of vmstorage, and the responses must be equal.
Independently of that, the data of every tenant is compared with what was sent for it. All the servers listen on 127.0.0.1.

Don't run it in the last hour before midnight UTC: vmstorage creates the index entries of the next day then, which series/count counts, too.
"""
import json, os, re, signal, socket, struct, subprocess, sys, tempfile, time, urllib.error, urllib.parse, urllib.request

import own_pages

BIN, RUST = map(os.path.abspath, sys.argv[1:3])
WORK = sys.argv[3] if len(sys.argv) > 3 else tempfile.mkdtemp(prefix="cluster-compat-")
TENANTS = ["0:0", "1:0", "1:2", "4294967295:7"]
NOW = int(time.time()) // 60 * 60 * 1000 - 120_000
MINUTE = 60_000


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http(method, url, data=None, headers={}):
    """Returns the status and the body."""
    r = urllib.request.Request(url, data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(r, timeout=60) as resp:
            return resp.status, resp.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()


class Cluster:
    def __init__(self, name, vmstorage):
        self.name, self.vmstorage, self.procs = name, vmstorage, {}
        self.dir = f"{WORK}/{name}"
        os.makedirs(self.dir)
        self.ports = {k: free_port() for k in ("storage", "insert_rpc", "select_rpc", "insert", "select")}
        addr = {k: f"127.0.0.1:{p}" for k, p in self.ports.items()}
        self.url = {k: f"http://{a}" for k, a in addr.items()}
        self.args = {
            "vmstorage": [vmstorage, f"-storageDataPath={self.dir}/data", f"-httpListenAddr={addr['storage']}",
                          f"-vminsertAddr={addr['insert_rpc']}", f"-vmselectAddr={addr['select_rpc']}",
                          "-storage.vminsertConnsShutdownDuration=1s", "-enableIngestionAPI", "-retentionPeriod=1y",
                          "-search.maxUniqueTimeseries=1000"],
            "vminsert": [f"{BIN}/vminsert-prod", f"-httpListenAddr={addr['insert']}", f"-storageNode={addr['insert_rpc']}"],
            "vmselect": [f"{BIN}/vmselect-prod", f"-httpListenAddr={addr['select']}", f"-storageNode={addr['select_rpc']}",
                         f"-cacheDataPath={self.dir}/cache", "-search.latencyOffset=0s"],
        }
        for app, port in (("vmstorage", "storage"), ("vminsert", "insert"), ("vmselect", "select")):
            self.start(app, port)

    def start(self, app, port):
        log = open(f"{self.dir}/{app}.log", "a")
        self.procs[app] = subprocess.Popen(self.args[app], stdout=log, stderr=log)
        for _ in range(300):
            try:
                if http("GET", self.url[port] + "/health")[0] == 200:
                    return
            except OSError:
                time.sleep(0.1)
        raise RuntimeError(f"{app} doesn't start, see {log.name}")

    def stop(self, app):
        p = self.procs.pop(app)
        p.send_signal(signal.SIGINT)
        assert p.wait(60) == 0, f"{app} of {self.name} failed with {p.returncode}"

    def kill_all(self):
        for p in self.procs.values():
            p.kill()
            p.wait()

    def metric(self, name):
        page = http("GET", self.url["storage"] + "/metrics")[1].decode()
        return sum(int(float(v)) for v in re.findall(rf"^{re.escape(name)}(?:{{.*}})? (\S+)$", page, re.M))

    def wait_rows(self, count):
        """Waits until vmstorage has got the rows, and makes them visible."""
        for _ in range(300):
            if self.metric("vm_rows_added_to_storage_total") >= count:
                break
            time.sleep(0.1)
        got = self.metric("vm_rows_added_to_storage_total")
        assert got == count, f"{self.name}: {got} rows instead of {count}"
        assert http("POST", self.url["storage"] + "/internal/force_flush")[0] == 200


def varint(n):
    out = b""
    while n > 127:
        out, n = out + bytes([n & 127 | 128]), n >> 7
    return out + bytes([n])


def field(num, data):
    return varint(num << 3 | 2) + varint(len(data)) + data


def remote_write(series, metadata=()):
    """A snappy block with prompb.WriteRequest."""
    msg = b""
    for labels, samples in series:
        ts = b"".join(field(1, field(1, k.encode()) + field(2, v.encode())) for k, v in labels.items())
        ts += b"".join(field(2, b"\x09" + struct.pack("<d", v) + b"\x10" + varint(t)) for t, v in samples)
        msg += field(1, ts)
    for name, help_ in metadata:
        msg += field(3, b"\x08\x01" + field(2, name.encode()) + field(4, help_.encode()))
    out = varint(len(msg))
    for i in range(0, len(msg), 60):
        chunk = msg[i:i + 60]
        out += bytes([len(chunk) - 1 << 2]) + chunk
    return out


def model(tenant):
    """The samples of a tenant. All the tenants have the same names, but another number of series and other values."""
    i = TENANTS.index(tenant)
    return {(name, f"h{h}"): [(NOW - k * MINUTE, 1000 * i + 10 * h + k) for k in range(10)]
            for name in ("cpu.user", "cpu_system") for h in range(2 + i)}


def ingest(c):
    rows = 0
    ins = c.url["insert"] + "/insert"
    for tenant in TENANTS:
        lines = ["# HELP cpu_system Time of " + tenant, "# TYPE cpu_system counter"]
        for (name, host), samples in model(tenant).items():
            lines += [f'{name}{{host="{host}",dc="a é"}} {v} {t}' for t, v in samples]
            rows += len(samples)
        path = f"{ins}/{tenant}/prometheus/api/v1/import/prometheus"
        status, body = http("POST", path, "\n".join(lines).encode())
        assert status == 204, (status, body)
    # Another protocol, and tenants given by labels and headers.
    body = f"mem,host=a used=1,free=2 {NOW * 1_000_000}\nmem,host=b used=3 {NOW * 1_000_000}"
    assert http("POST", f"{ins}/7/influx/write", body.encode())[0] == 204
    body = "".join(f'multi{{vm_account_id="{a}",vm_project_id="{p}",x="{a}{p}"}} {a} {NOW}\n' for a, p in ((8, 0), (8, 1), (0, 0)))
    assert http("POST", f"{ins}/multitenant/prometheus/api/v1/import/prometheus", body.encode())[0] == 204
    headers = {"AccountID": "9", "ProjectID": "1"}
    http("POST", f"{ins}/prometheus/api/v1/import/prometheus", f"header 1 {NOW}".encode(), headers)
    return rows + 3 + 3


QUERIES = [
    ("query", {"query": '{__name__=~"cpu.*"}', "time": NOW / 1000}),
    ("query", {"query": "sum(cpu_system) by (host)", "time": NOW / 1000}),
    ("query", {"query": 'count({__name__!=""})', "time": NOW / 1000}),
    ("query", {"query": '{__graphite__="cpu.*"}', "time": NOW / 1000}),
    ("query", {"query": '{host=~"h0|h2",dc!~"b.*"}', "time": NOW / 1000}),
    ("query", {"query": 'foo{bar=~"("}', "time": NOW / 1000}),
    ("query_range", {"query": "rate(cpu_system[5m])", "start": NOW / 1000 - 600, "end": NOW / 1000, "step": 60}),
    ("query_range", {"query": "max({host!=\"\"}) by (__name__)", "start": NOW / 1000 - 600, "end": NOW / 1000, "step": 60}),
    ("series", {"match[]": '{host="h1"}', "start": NOW / 1000 - 600}),
    ("labels", {"start": NOW / 1000 - 600}),
    ("labels", {"match[]": "mem_used", "start": NOW / 1000 - 600}),
    ("label/host/values", {"start": NOW / 1000 - 600}),
    ("label/__name__/values", {"start": NOW / 1000 - 600}),
    ("label/no/values", {}),
    ("status/tsdb", {"topN": 5, "focusLabel": "host", "date": time.strftime("%Y-%m-%d", time.gmtime(NOW / 1000))}),
    ("status/metric_names_stats", {"limit": 1000}),
    ("series/count", {}),
    ("metadata", {}),
    ("metadata", {"metric": "cpu_system"}),
    ("export", {"match[]": '{__name__!=""}'}),
]


def normalize(path, body):
    text = own_pages.mask(body).decode(errors="backslashreplace")
    # The last request depends on when the query was made.
    text = re.sub(r'"(lastRequestTimestamp|lastQueryRequestTimestamp|executionTimeMsec|statsCollectedSince)":\s*"?\d+"?', r'"\1":0', text)
    text = re.sub(r"127\.0\.0\.1:\d+", "ADDR", text)
    if path == "export":
        return sorted(text.splitlines())
    if path in ("series", "status/metric_names_stats") and text.startswith("{"):
        # The order is arbitrary.
        resp = json.loads(text)
        for key in ("data", "records"):
            if key in resp:
                resp[key].sort(key=lambda v: json.dumps(v, sort_keys=True))
        return resp
    return text


def read_all(c):
    """Responses of vmselect to all the queries for every tenant."""
    out = {}
    for tenant in [*TENANTS, "7", "8:1", "9:1", "5", "multitenant"]:
        for path, args in QUERIES:
            url = f"/select/{tenant}/prometheus/api/v1/{path}?" + urllib.parse.urlencode({**args, "nocache": 1})
            status, body = http("GET", c.url["select"] + url)
            out[url] = status, normalize(path, body)
        for path in ("metrics/find?query=*", "metrics/find?query=cpu.*", "tags/host", "tags"):
            url = f"/select/{tenant}/graphite/{path}"
            status, body = http("GET", c.url["select"] + url)
            out[url] = status, normalize(path, body)
    for args in ({}, {"start": NOW / 1000 - 600, "end": NOW / 1000}, {"start": 1, "end": 2}):
        url = "/admin/tenants?" + urllib.parse.urlencode(args)
        out[url] = http("GET", c.url["select"] + url)
    return out


def check_model(c, deleted=()):
    """Every tenant has exactly the samples which were sent for it."""
    for tenant in TENANTS:
        url = f"{c.url['select']}/select/{tenant}/prometheus/api/v1/export?" + urllib.parse.urlencode(
            {"match[]": '{__name__=~"cpu.*"}', "start": NOW / 1000 - 3600})
        got = {}
        for line in http("GET", url)[1].decode().splitlines():
            s = json.loads(line)
            assert s["metric"]["dc"] == "a é", s
            got[s["metric"]["__name__"], s["metric"]["host"]] = list(zip(s["timestamps"], s["values"]))
        want = {k: sorted(v) for k, v in model(tenant).items() if (tenant, k[1]) not in deleted}
        assert got == want, (c.name, tenant, got, want)


def snapshots(c):
    u = c.url["storage"] + "/snapshot"
    out = []

    def call(method, path):
        status, body = http(method, u + path)
        out.append((method, re.sub(r"\d{14}-[0-9A-F]+", "SNAP", path), status, re.sub(rb"\d{14}-[0-9A-F]+", b"SNAP", body)))
        return body

    names = [json.loads(call("POST", "/create"))["snapshot"] for _ in range(3)]
    assert json.loads(call("GET", "/list"))["snapshots"] == sorted(names)
    for name in names:
        assert os.path.isdir(f"{c.dir}/data/snapshots/{name}")
    call("POST", "/delete?snapshot=" + names[0])
    call("POST", "/delete?snapshot=" + names[0])
    assert json.loads(call("GET", "/list"))["snapshots"] == sorted(names[1:])
    call("GET", "/create")
    call("POST", "/delete_all")
    call("GET", "/list")
    call("GET", "/unknown")
    return out


def ingestion_api(c):
    """Remote write directly to vmstorage. Returns the responses and the number of the added rows."""
    base, out = c.url["storage"], []
    data = remote_write([({"__name__": "rw", "a": "b"}, [(NOW, 1.5), (NOW - MINUTE, 2.5)])], [("rw", "some help")])
    tenants = remote_write([({"__name__": "rw_multi", "vm_account_id": str(a), "vm_project_id": "3"}, [(NOW, a)]) for a in (20, 21)])
    limits = remote_write([({"__name__": "rw_limit", "x" * 257: "a"}, [(NOW, 1)]), ({"__name__": "rw_limit", "a": "b" * 70000}, [(NOW, 1)]),
                           ({"__name__": "rw_limit", **{f"l{i}": "a" for i in range(41)}}, [(NOW, 1)])])
    for method, path, body, headers in (
        ("POST", "/insert/20:3/prometheus/api/v1/write", data, {}),
        ("POST", "/insert/20:3/prometheus?extra_label=extra=1", data, {}),
        ("POST", "/insert/prometheus/api/v1/push", data, {"AccountID": "22"}),
        ("POST", "/insert/multitenant/prometheus/api/v1/write", tenants, {}),
        ("POST", "/insert/20:3/prometheus/api/v1/write", limits, {}),
        ("POST", "/insert/20:3/prometheus/api/v1/write", b"garbage", {}),
        ("POST", "/insert/20:3/prometheus/api/v1/write?extra_label=x", data, {}),
        ("POST", "/insert/a:b/prometheus/api/v1/write", data, {}),
        ("POST", "/insert/1:2:3/prometheus/api/v1/write", data, {}),
        ("GET", "/insert/1/prometheus/api/v1/write?get_vm_proto_version=1", None, {}),
        ("POST", "/insert/1/influx/write", b"a b=1", {}),
        ("GET", "/insert", None, {}),
        ("GET", "/", None, {}),
        ("GET", "/select/0/x", None, {}),
        ("GET", "/internal/force_flush", None, {}),
        ("POST", "/internal/log_new_series?seconds=x", b"", {}),
        ("POST", "/internal/force_merge?partition_prefix=x", b"", {}),
    ):
        status, body = http(method, base + path, body, headers)
        out.append((method, path, status, normalize(path, body)))
    return out, 2 * 3 + 2


def metric_names(c):
    page = http("GET", c.url["storage"] + "/metrics")[1].decode().replace(c.dir, "DIR")
    page = re.sub(r"127\.0\.0\.1:\d+", "ADDR", page)
    names = {line.rsplit(" ", 1)[0] for line in page.splitlines() if line and line[0] != "#"}
    # The limit on connections exists only in the port, see README.
    names -= {f'vm_rejected_conns_total{{reason="{r}"}}' for r in ("cannot_start_thread", "too_many_conns")}
    # The buckets of histograms depend on the values, and the runtimes differ.
    return {n for n in names if "vmrange=" not in n and not n.startswith(("go_", "process_", "vm_app_version", "flag{", "vm_log_messages_total"))}


def run(name, vmstorage):
    c = Cluster(name, vmstorage)
    try:
        rows = ingest(c) + 1
        c.wait_rows(rows)
        result = {"loaded": read_all(c)}
        check_model(c)
        result["snapshots"] = snapshots(c)

        # Deleting series of one tenant, and of several tenants at once.
        deletes = [("1:2", '{host="h1"}'), ("multitenant", '{vm_account_id="4294967295",host="h0"}'), ("1:0", "nothing"), ("1:0", "{")]
        result["delete"] = [http("POST", f"{c.url['select']}/delete/{t}/prometheus/api/v1/admin/tsdb/delete_series?" +
                                 urllib.parse.urlencode({"match[]": m})) for t, m in deletes]
        deleted = {("1:2", "h1"), ("4294967295:7", "h0")}
        check_model(c, deleted)
        result["deleted"] = read_all(c)

        result["ingestion API"], n = ingestion_api(c)
        rows += n
        c.wait_rows(rows)
        result["metric names"] = metric_names(c)

        # Rows acknowledged right before the shutdown must survive it. vminsert and vmselect reconnect afterwards.
        late = "\n".join(f'late{{n="{i}"}} {i} {NOW}' for i in range(20_000))
        before = c.metric("vm_vminsert_metrics_read_total")
        assert http("POST", c.url["insert"] + "/insert/30:1/prometheus/api/v1/import/prometheus", late.encode())[0] == 204
        while c.metric("vm_vminsert_metrics_read_total") < before + 20_000:
            time.sleep(0.005)
        c.stop("vmstorage")
        c.start("vmstorage", "storage")
        for _ in range(100):
            count = http("GET", f"{c.url['select']}/select/30:1/prometheus/api/v1/series/count")
            if count[0] == 200:
                break
            time.sleep(0.1)
        # The number of series is counted in the index, so it isn't limited by -search.maxUniqueTimeseries.
        assert json.loads(count[1])["data"] == [20_000], count
        url = f"{c.url['select']}/select/30:1/prometheus/api/v1/"
        too_many = http("GET", url + f"query?query=late&time={NOW / 1000}")
        result["limit"] = too_many[0], normalize("query", too_many[1])
        check_model(c, deleted)
        result["restarted"] = read_all(c)

        # The cluster goes on working.
        body = f"after 5 {NOW}".encode()
        for _ in range(100):
            if http("POST", c.url["insert"] + "/insert/1:2/prometheus/api/v1/import/prometheus", body)[0] == 204:
                break
            time.sleep(0.1)
        c.wait_rows(1)
        got = http("GET", f"{c.url['select']}/select/1:2/prometheus/api/v1/query?query=after&time={NOW / 1000}")
        assert json.loads(got[1])["data"]["result"][0]["value"][1] == "5", got
        for app in ("vmselect", "vminsert", "vmstorage"):
            c.stop(app)
        return result
    finally:
        c.kill_all()


def compare(path, go, rust, diffs):
    if isinstance(go, dict):
        for k in go:
            compare(f"{path} {k}", go[k], rust[k], diffs)
    elif isinstance(go, set):
        for side, names in (("only Go", go - rust), ("only Rust", rust - go)):
            diffs += [f"{path}: {side}: {n}" for n in sorted(names)]
    elif isinstance(go, list) and len(go) == len(rust):
        for i, (g, r) in enumerate(zip(go, rust)):
            compare(f"{path}[{i}]", g, r, diffs)
    elif go != rust:
        diffs.append(f"{path}:\n  Go:   {str(go)[:1500]}\n  Rust: {str(rust)[:1500]}")


go, rust = run("go", f"{BIN}/vmstorage-prod"), run("rust", RUST)
diffs = []
compare("", go, rust, diffs)
print("\n".join(diffs))
n = sum(len(go[k]) for k in ("loaded", "deleted", "restarted", "snapshots", "delete", "ingestion API"))
print(f"{n} responses and {len(go['metric names'])} metric names compared, {len(diffs)} differences; logs and data are in {WORK}")
sys.exit(1 if diffs else 0)
