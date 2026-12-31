#!/usr/bin/env python3
"""Check that the Rust vminsert does the same as the official one in front of the official vmstorage and vmselect.

  esinsert_compat.py <dir with vmstorage-prod, vminsert-prod and vmselect-prod> <Rust vminsert> [dir with a legacy vmstorage-prod]

The same requests go through both kinds of vminsert to three vmstorage nodes. The responses, the metrics and the contents of every
single node must be equal, so both must choose the same nodes for every series. The clusters run one after the other on the same
ports, since the nodes are chosen by their addresses. All the servers listen on 127.0.0.1.
"""
import concurrent.futures, json, os, re, shutil, signal, socket, subprocess, sys, tempfile, time, urllib.error, urllib.parse, urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import own_pages
from compare_payloads import T, f_bytes, f_double, f_varint, ingestion, line_protocols, snappy

BIN, RUST = map(os.path.abspath, sys.argv[1:3])
LEGACY = os.path.abspath(sys.argv[3]) if len(sys.argv) > 3 else None
GO = f"{BIN}/vminsert-prod"
WORK = tempfile.mkdtemp(prefix="vminsert-compat-", dir=os.environ.get("TMPDIR"))
NODES = 3


def free_ports(names):
    socks = {n: socket.socket() for n in names}
    for s in socks.values():
        s.bind(("127.0.0.1", 0))
    ports = {n: s.getsockname()[1] for n, s in socks.items()}
    for s in socks.values():
        s.close()
    return ports


PORT = free_ports([f"{k}{i}" for k in ("http", "ins", "sel", "select") for i in range(NODES)]
                  + ["insert", "native", "graphite", "influx", "opentsdb", "opentsdbhttp", "top", "all"])


def http(method, url, data=None, headers={}):
    """Returns the status, the interesting headers and the body."""
    r = urllib.request.Request(url, data=data, method=method, headers=headers)
    try:
        resp = urllib.request.urlopen(r, timeout=60)
    except urllib.error.HTTPError as e:
        resp = e
    with resp:
        return resp.status, {k: resp.headers.get(k) for k in ("Content-Type", "X-Influxdb-Version")}, resp.read()


class Cluster:
    def __init__(self, name, storage=f"{BIN}/vmstorage-prod", node_flags={}):
        self.dir, self.procs = f"{WORK}/{name}", {}
        os.makedirs(self.dir)
        self.storage, self.node_flags = storage, node_flags

    def start(self, name, binary, port, *args, wait=True):
        log = open(f"{self.dir}/{name}.log", "a")
        self.procs[name] = subprocess.Popen([binary, f"-httpListenAddr=127.0.0.1:{PORT[port]}", *args], stdout=log, stderr=log)
        for _ in range(300 if wait else 0):
            try:
                if http("GET", f"http://127.0.0.1:{PORT[port]}/health")[0] == 200:
                    return
            except OSError:
                time.sleep(0.05)
            assert self.procs[name].poll() is None, f"{name} doesn't start, see {log.name}"

    def start_node(self, i):
        self.start(f"vmstorage{i}", self.storage, f"http{i}", f"-storageDataPath={self.dir}/data{i}", f"-vminsertAddr=127.0.0.1:{PORT[f'ins{i}']}",
                   f"-vmselectAddr=127.0.0.1:{PORT[f'sel{i}']}", "-retentionPeriod=100y", "-storage.vminsertConnsShutdownDuration=1s",
                   *self.node_flags.get(i, []))

    def start_nodes(self, idxs=range(NODES)):
        for i in idxs:
            self.start_node(i)

    def start_vminsert(self, binary, *args, name="vminsert", port="insert", nodes=None):
        nodes = nodes or ",".join(f"127.0.0.1:{PORT[f'ins{i}']}" for i in range(NODES))
        self.start(name, binary, port, f"-storageNode={nodes}", *args)
        # The nodes are dialed after 200 ms. Blocks sent before this may get less replicas.
        time.sleep(0.7)

    def stop(self, name, sig=signal.SIGINT):
        p = self.procs.pop(name)
        p.send_signal(sig)
        code = p.wait(90)
        assert sig == signal.SIGKILL or code == 0, f"{name} failed with {code}, see {self.dir}"

    def __enter__(self):
        return self

    def __exit__(self, *_):
        for p in self.procs.values():
            p.kill()
            p.wait()

    def metrics(self, port):
        page = http("GET", f"http://127.0.0.1:{PORT[port]}/metrics")[2].decode()
        return {k: float(v) for k, v in (line.rsplit(" ", 1) for line in page.splitlines() if line and line[0] != "#")}

    def total(self, port, prefix):
        return sum(v for k, v in self.metrics(port).items() if k.startswith(prefix))

    def rows(self):
        return sum(self.total(f"http{i}", "vm_rows_added_to_storage_total") for i in range(NODES) if f"vmstorage{i}" in self.procs)

    def settle(self, port="insert"):
        """Waits until nothing is on the way."""
        last, same = None, 0
        while same < 4:
            now = (self.rows(), self.total(port, "vm_rpc_rows_pending"), self.total(port, "vm_rpc_rows_sent_total"))
            same = same + 1 if now == last and now[1] == 0 else 0
            last = now
            time.sleep(0.25)

    def contents(self):
        """The series and the metadata of all the tenants in every single node."""
        out = []
        for i in range(NODES):
            if f"vmstorage{i}" not in self.procs:
                continue
            assert http("POST", f"http://127.0.0.1:{PORT[f'http{i}']}/internal/force_flush")[0] == 200
            self.start(f"vmselect{i}", f"{BIN}/vmselect-prod", f"select{i}", f"-storageNode=127.0.0.1:{PORT[f'sel{i}']}")
            url = f"http://127.0.0.1:{PORT[f'select{i}']}/select/"
            args = urllib.parse.urlencode({"match[]": '{__name__!~"nothing"}', "start": 0, "end": 4e9})
            status, _, body = http("GET", f"{url}multitenant/prometheus/api/v1/export?{args}")
            assert status == 200, body
            meta = [json.loads(http("GET", f"{url}{t}/prometheus/api/v1/metadata")[2]).get("data") for t in ("0", "1:2", "7", "8:1")]
            out.append({"series": sorted(map(sort_samples, body.decode().splitlines())), "metadata": meta})
            self.stop(f"vmselect{i}")
        return out


def sort_samples(line):
    """The order of samples with the same timestamp depends on the order of blocks."""
    s = json.loads(line)
    samples = sorted(zip(s["timestamps"], map(str, s["values"])))
    return json.dumps([sorted(s["metric"].items()), samples], ensure_ascii=False)


def insert_path(tenant, path):
    path, _, args = path.partition("?")
    if path == "/write":
        path = "/influx/write"
    elif path.startswith("/api/v1/"):
        path = "/prometheus" + path
    return f"/insert/{tenant}{path}" + (args and "?" + args)


def multitenant_write():
    def series(name, labels, v):
        labels = [("__name__", name), *labels]
        return f_bytes(1, b"".join(f_bytes(1, f_bytes(1, k) + f_bytes(2, x)) for k, x in labels) + f_bytes(2, f_double(1, v) + f_varint(2, T)))

    out = b""
    for i in range(60):
        out += series("mt", [("i", str(i)), ("vm_account_id", str(i % 4)), ("vm_project_id", str(i % 3))], i)
        out += series("old", [("VictoriaMetrics_AccountID", "8"), ("VictoriaMetrics_ProjectID", "1"), ("i", str(i))], i)
        out += series("bad", [("vm_account_id", "x"), ("i", str(i))], i)
    meta = lambda name, a, p: f_bytes(3, f_varint(1, 1) + f_bytes(2, name) + f_bytes(4, "h") + f_varint(11, a) + f_varint(12, p))
    return out + b"".join(meta(f"meta{i}", 8, 1) for i in range(20))


def send_all():
    """All the protocols for several tenants, and requests with errors. Returns the responses."""
    base, out = {k: f"http://127.0.0.1:{PORT[k]}" for k in ("insert", "opentsdb", "opentsdbhttp")}, []

    def call(name, method, path, body=None, headers={}, listener="insert"):
        status, hdrs, body = http(method, base[listener] + path, body, headers)
        text = re.sub(r"127\.0\.0\.1:\d+", "ADDR", own_pages.mask(body).decode(errors="backslashreplace"))
        text = re.sub(r'"timestamp": ?\d+', '"timestamp":0', text)
        out.append((name, method, path, status, hdrs, text))

    for tenant in ("0", "1:2", "4294967295:7", "multitenant"):
        for name, path, body, headers in ingestion():
            if path.startswith("/tags/"):
                continue
            listener, sep, rest = path.partition(":")
            if sep and listener in base:
                call(name, "POST", f"/insert/{tenant}{rest}", body, headers, listener)
            else:
                call(name, "POST", insert_path(tenant, path), body, headers)
    lines = "\n".join(f'many{{i="{i}",x="a"}} {i} {T}' for i in range(5000)).encode()
    text = "/prometheus/api/v1/import/prometheus"
    call("many", "POST", f"/insert/7{text}", lines)
    call("influx many", "POST", "/insert/7/influx/write", "\n".join(f"im,i={i} a={i},b=2,c=3 {T}000000" for i in range(2000)).encode())
    call("influx tenants", "POST", "/insert/multitenant/influx/write",
         "\n".join(f"it,i={i},vm_account_id={i % 5} a={i},b=2 {T}000000" for i in range(100)).encode())
    call("multitenant", "POST", "/insert/multitenant/prometheus/api/v1/write", snappy(multitenant_write()), {"Content-Encoding": "snappy"})
    call("metadata", "POST", f"/insert/8:1{text}", "\n".join(f"# HELP m{i} help {i}\n# TYPE m{i} gauge\nm{i} 1 {T}" for i in range(50)).encode())
    # Tenants from headers.
    for i, headers in enumerate(({}, {"AccountID": "9"}, {"ProjectID": "3"}, {"AccountID": "9", "ProjectID": "3"}, {"AccountID": "multitenant"},
                                 {"AccountID": "x"}, {"AccountID": "9", "ProjectID": "-1"})):
        call("headers", "POST", f"/insert{text}", f'header{{i="{i}",vm_account_id="6"}} {i} {T}'.encode(), headers)
        call("headers and path", "POST", f"/insert/5{text}", f'header_path{{i="{i}"}} {i} {T}'.encode(), headers)
    # The limits.
    big = f'big{{a="{"x" * 5000}"}} 1 {T}\nbig{{{"y" * 300}="1"}} 1 {T}\nbig{{{",".join(f"l{i}=\"1\"" for i in range(45))}}} 1 {T}\nbig 1 {T}'
    call("limits", "POST", f"/insert/3{text}", big.encode())
    for path in ("/", "/insert", "/insert/", "/insert/0", "/insert/0/", "/insert/a:b/influx/write", "/insert/1:2:3/influx/write", "/insert/:/x",
                 "/insert/99999999999/influx/write", "/insert/0/nosuch", "/insert/0/influx/query", "/insert/0/influx/health", "/insert/0/influx/ping",
                 "/insert/0/newrelic", "/insert/0/newrelic/inventory/deltas", "/insert/0/datadog/api/v1/validate", "/insert/0/datadog/api/v1/validate/",
                 "/insert/0/datadog/api/v1/check_run", "/insert/0/datadog/intake", "/insert/0/datadog/api/v1/metadata", "/insert/0/datadog/zz",
                 "/insert/0/prometheus/api/v1/write?get_vm_proto_version=1", "/insert/0/opentelemetry/v1/metrics", "/insert/0//-/reload", "/-/reload",
                 "/select/0/prometheus/api/v1/query", "//insert//1//influx//ping", "/insert/multitenant/influx/ping", "/write", "/api/v1/write"):
        call("GET", "GET", path)
    call("firehose", "POST", "/insert/0/opentelemetry/v1/metrics", b'{"requestId":"a","timestamp":1,"records":[]}',
         {"Content-Type": "application/json", "X-Amz-Firehose-Protocol-Version": "1.0", "X-Amz-Firehose-Request-Id": "abc"})
    for tenant, path in (("0", "/api/put"), ("x", "/api/put"), ("0", "/zz")):
        call("opentsdbhttp", "POST", f"/insert/{tenant}{path}", b"[]", {}, "opentsdbhttp")
    call("opentsdbhttp", "POST", "/api/put", b"[]", {}, "opentsdbhttp")
    for _, listener, net, data in line_protocols():
        data += {"graphite": f"gt;vm_account_id=4;net={net} 1 {T // 1000}\n", "influx": f"gt,vm_account_id=4,net={net} v=1 {T}000000\n",
                 "opentsdb": f"put gto {T // 1000} 1 vm_account_id=4 net={net}\n"}[listener].encode()
        with socket.socket(type=socket.SOCK_STREAM if net == "tcp" else socket.SOCK_DGRAM) as s:
            s.connect(("127.0.0.1", PORT[listener]))
            s.sendall(data)
    return out


LISTENERS = [f"-{flag}=127.0.0.1:{PORT[name]}" for flag, name in (
    ("graphiteListenAddr", "graphite"), ("influxListenAddr", "influx"), ("opentsdbListenAddr", "opentsdb"),
    ("opentsdbHTTPListenAddr", "opentsdbhttp"), ("clusternativeListenAddr", "native"))]
# The metrics which depend on the timing or on the runtime, or exist only in the port (see README).
SKIPPED_METRICS = re.compile(r"go_|process_|vm_app_|flag\{|vm_log_messages_total|vm_rejected_conns_total|.*(vmrange=|_duration_seconds|_seconds_total)"
                             r"|vm_(tcpdialer|tcplistener)_.*(bytes|calls|conns)|vm_http_conn|vm_memory|vm_available|vm_cache|vm_concurrent|.*cpu|vm_http_requests_all"
                             r"|vm_tcp|vm_filestream|vm_fs_|vm_blocked|vm_relabel_config_last_reload_success_timestamp")
# The number of blocks depends on the timing, too, but the metrics must exist.
UNSTABLE_VALUES = re.compile(r"vm_rows_per_insert|vm_zstd_|vm_protoparser_(blocks|read_calls)|vm_.*blocks_read|vm_(vminsert|clusternative)")


def metrics_of(c, port="insert"):
    m = c.metrics(port)
    norm = lambda k: re.sub(r"127\.0\.0\.1:\d+", lambda a: next(n for n, p in PORT.items() if a[0].endswith(f":{p}")), k)
    return {norm(k): 0 if UNSTABLE_VALUES.match(k) else v for k, v in m.items() if not SKIPPED_METRICS.match(k)}


def protocols(name, binary, *flags, **kwargs):
    """Sends everything, and returns what has arrived at every node."""
    with Cluster(name, **kwargs) as c:
        c.start_nodes()
        c.start_vminsert(binary, *LISTENERS, *flags)
        responses = send_all()
        c.settle()
        return {"responses": responses, "metrics": metrics_of(c), "contents": c.contents()}


def relabeling(name, binary):
    path = f"{WORK}/{name}.yaml"
    with open(path, "w") as f:
        f.write("- action: drop\n  source_labels: [__name__]\n  regex: 'many|dd.*'\n- target_label: added\n  replacement: v\n"
                "- source_labels: [i]\n  regex: '1.*'\n  target_label: vm_account_id\n  replacement: '77'\n"
                "- source_labels: [i]\n  regex: '2.*'\n  target_label: __name__\n  replacement: renamed\n")
    with Cluster(name) as c:
        c.start_nodes()
        c.start_vminsert(binary, *LISTENERS, f"-relabelConfig={path}", "-relabelConfigCheckInterval=300ms", "-sortLabels",
                         "-usePromCompatibleNaming", "-influxSkipSingleField", "-influxDBLabel=database")
        out = {"responses": send_all()}
        c.settle()
        out["metrics"] = metrics_of(c)
        # A broken config, the same one, and another one.
        old = open(path).read()
        for config, sig in (("- foo", None), (old, None), (old, signal.SIGHUP), (old + "- target_label: second\n  replacement: w\n", None)):
            with open(path + ".tmp", "w") as f:
                f.write(config)
            os.rename(path + ".tmp", path)
            if sig:
                c.procs["vminsert"].send_signal(sig)
            time.sleep(1)
            m = c.metrics("insert")
            out.setdefault("reloads", []).append((m["vm_relabel_config_last_reload_successful"], m["vm_relabel_config_reloads_errors_total"] > 0,
                                                  m["vm_relabel_config_reloads_total"]))
        http("POST", f"http://127.0.0.1:{PORT['insert']}/insert/0/prometheus/api/v1/import/prometheus", f"reloaded 1 {T}".encode())
        c.settle()
        out["contents"] = c.contents()
        return out


def unavailable_nodes(name, binary, *flags):
    """A read-only node, and another one which is down at first."""
    text = f"http://127.0.0.1:{PORT['insert']}/insert/1:2/prometheus/api/v1/import/prometheus"
    with Cluster(name, node_flags={0: ["-storage.minFreeDiskSpaceBytes=1000TB"]}) as c:
        c.start_nodes([0, 1])
        c.start_vminsert(binary, *flags)
        time.sleep(1)
        statuses = []

        def send(metric):
            for _ in range(3):
                body = "\n".join(f'{metric}{{i="{i}"}} {i} {T}' for i in range(3000)).encode()
                statuses.append(http("POST", text, body)[0])
                time.sleep(0.7)

        # The node 0 becomes read-only with the first block, whose rows go to the next node.
        send("a")
        c.settle()
        rows = c.rows()
        m = metrics_of(c)
        c.start_node(2)
        time.sleep(1.5)
        send("b")
        c.settle()
        out = {"statuses": statuses, "rows": rows, "contents": c.contents()}
        for state in ("reachable", "read_only"):
            out[state] = {k: v for k, v in m.items() if f"vmstorage_is_{state}" in k}
        series = {line for node in out["contents"] for line in node["series"]}
        assert len(series) == 6000, len(series)
        return out


def read_only_recovery(name, binary):
    """A node which leaves the read-only mode gets data again. This is checked every 30 seconds."""
    text = f"http://127.0.0.1:{PORT['insert']}/insert/1:2/prometheus/api/v1/import/prometheus"
    flag = 'vm_rpc_vmstorage_is_read_only{name="vminsert", addr="127.0.0.1:%d", rpc_call="metric_rows"}' % PORT["ins0"]
    body = lambda metric: "\n".join(f'{metric}{{i="{i}"}} {i} {T}' for i in range(3000)).encode()
    with Cluster(name, node_flags={0: ["-storage.minFreeDiskSpaceBytes=1000TB"]}) as c:
        c.start_nodes()
        c.start_vminsert(binary)
        http("POST", text, body("a"))
        c.settle()
        states = [c.metrics("insert")[flag]]
        c.stop("vmstorage0")
        c.node_flags = {}
        c.start_node(0)
        # The first check finds the broken connection.
        for _ in range(100):
            if c.metrics("insert")[flag] == 0:
                break
            time.sleep(1)
        states.append(c.metrics("insert")[flag])
        # The answer to the check mustn't be an error for vmstorage.
        time.sleep(1)
        errors = {k: v for k, v in c.metrics("http0").items() if re.search("(parse|read|process)_errors.*clusternative|vminsert_conn_errors", k)}
        http("POST", text, body("b"))
        c.settle()
        log = open(f"{c.dir}/vmstorage0.log").read()
        return {"states": states, "errors": errors, "logged errors": len(re.findall("\terror\t", log)), "contents": c.contents()}


def blocked(name, binary, *flags, up=()):
    """The ingestion waits for the nodes which are down."""
    text = f"http://127.0.0.1:{PORT['insert']}/insert/1/prometheus/api/v1/import/prometheus"
    body = "\n".join(f'a{{i="{i}"}} {i} {T}' for i in range(3000)).encode()
    with Cluster(name) as c:
        c.start_nodes(up)
        c.start_vminsert(binary, *flags)
        with concurrent.futures.ThreadPoolExecutor(1) as pool:
            response = pool.submit(http, "POST", text, body)
            time.sleep(3)
            was_blocked = not response.done()
            c.start_nodes([i for i in range(NODES) if i not in up])
            status = response.result(30)[0]
        c.settle()
        contents = c.contents()
        return {"blocked": was_blocked, "status": status, "rows": sum(len(n["series"]) for n in contents), "contents": contents if flags else []}


def restart_node(name, binary, *flags):
    """Nothing may get lost when nodes and vminsert are stopped gracefully during the ingestion."""
    url = f"http://127.0.0.1:{PORT['insert']}/insert/3/prometheus/api/v1/import/prometheus"
    with Cluster(name) as c:
        c.start_nodes()
        c.start_vminsert(binary, *flags)
        n = 0
        for step in range(30):
            body = "\n".join(f'r{{i="{i}"}} {i} {T}' for i in range(n, n + 1000)).encode()
            n += 1000
            assert http("POST", url, body)[0] == 204
            if step == 10:
                c.stop("vmstorage1")
            if step == 20:
                c.start_node(1)
        # The rows accepted right before the stop must be sent.
        c.stop("vminsert")
        # The nodes process the acknowledged blocks in the background.
        time.sleep(1.5)
        for i in range(NODES):
            http("POST", f"http://127.0.0.1:{PORT[f'http{i}']}/internal/force_flush")
        c.start("vmselect", f"{BIN}/vmselect-prod", "all", "-storageNode=" + ",".join(f"127.0.0.1:{PORT[f'sel{i}']}" for i in range(NODES)))
        q = urllib.parse.urlencode({"query": "count(r)", "time": T // 1000})
        got = json.loads(http("GET", f"http://127.0.0.1:{PORT['all']}/select/3/prometheus/api/v1/query?{q}")[2])
        assert got["data"]["result"][0]["value"][1] == str(n), got
        return {"series": n}


def multilevel(name, top, bottom):
    """vminsert -> vminsert -> vmstorage."""
    with Cluster(name) as c:
        c.start_nodes()
        c.start_vminsert(bottom, f"-clusternativeListenAddr=127.0.0.1:{PORT['native']}", "-clusternative.vminsertConnsShutdownDuration=1s", port="top", name="bottom")
        c.start_vminsert(top, *LISTENERS[:-1], nodes=f"127.0.0.1:{PORT['native']}")
        responses = send_all()
        c.settle("insert")
        c.settle("top")
        out = {"responses": responses, "bottom metrics": metrics_of(c, "top"), "contents": c.contents()}
        c.stop("vminsert")
        c.stop("bottom")
        return out


def native_import(name, binary):
    """Data exported from vmselect in the native format is imported for the same tenants."""
    with Cluster(name) as c:
        c.start_nodes()
        c.start_vminsert(GO, *LISTENERS)
        send_all()
        c.settle()
        c.start("vmselect", f"{BIN}/vmselect-prod", "all", "-storageNode=" + ",".join(f"127.0.0.1:{PORT[f'sel{i}']}" for i in range(NODES)))
        args = urllib.parse.urlencode({"match[]": '{__name__!=""}', "start": 0, "end": 4e9})
        for i in range(NODES):
            http("POST", f"http://127.0.0.1:{PORT[f'http{i}']}/internal/force_flush")
        exported = {t: http("GET", f"http://127.0.0.1:{PORT['all']}/select/{t}/prometheus/api/v1/export/native?{args}")[2] for t in ("multitenant", "1:2")}
    with Cluster(name + "-import") as c:
        c.start_nodes()
        c.start_vminsert(binary)
        url = f"http://127.0.0.1:{PORT['insert']}/insert/"
        statuses = [http("POST", f"{url}multitenant/prometheus/api/v1/import/native", exported["multitenant"])[0],
                    http("POST", f"{url}55:5/prometheus/api/v1/import/native?extra_label=x=y", exported["1:2"])[0]]
        assert statuses == [204, 204] and len(exported["multitenant"]) > 100_000, statuses
        c.settle()
        return {"metrics": metrics_of(c), "contents": c.contents()}


def compare(path, go, rust, diffs):
    if isinstance(go, dict) and isinstance(rust, dict):
        for k in sorted({*go, *rust}):
            compare(f"{path} {k}", go.get(k, "missing"), rust.get(k, "missing"), diffs)
    elif path.endswith(" series") and isinstance(go, list):
        diffs += [f"{path}: only {side}: {line[:300]}" for side, a, b in (("Go", go, rust), ("Rust", rust, go)) for line in sorted({*a} - {*b})[:5]]
        if len(go) != len(rust):
            diffs.append(f"{path}: {len(go)} and {len(rust)} series")
    elif isinstance(go, (list, tuple)) and isinstance(rust, (list, tuple)) and len(go) == len(rust):
        for i, (g, r) in enumerate(zip(go, rust)):
            compare(f"{path}[{i}]" + (f" {go[:3]}" if i > 2 and isinstance(go, tuple) else ""), g, r, diffs)
    elif go != rust:
        diffs.append(f"{path}:\n  Go:   {str(go)[:1000]}\n  Rust: {str(rust)[:1000]}")


SCENARIOS = {
    "protocols": lambda name, b: protocols(name, b),
    "replication": lambda name, b: protocols(name, b, "-replicationFactor=2", "-enableMultitenancyViaHeaders=false", "-rpc.compressLevel=-5"),
    "relabeling": relabeling,
    "unavailable": unavailable_nodes,
    "unavailable, no rerouting": lambda name, b: unavailable_nodes(name, b, "-disableRerouting"),
    "read-only recovery": read_only_recovery,
    "blocked, no rerouting on unavailable": lambda name, b: blocked(name, b, "-disableReroutingOnUnavailable", up=(0, 1)),
    "blocked, all the nodes are down": blocked,
    "restart": restart_node,
    "native import": native_import,
    "multilevel top": lambda name, b: multilevel(name, b, GO),
    "multilevel bottom": lambda name, b: multilevel(name, GO, b),
    "multilevel both": lambda name, b: multilevel(name, b, b),
}
if LEGACY:
    SCENARIOS["legacy vmstorage"] = lambda name, b: protocols(name, b, storage=f"{LEGACY}/vmstorage-prod")

all_diffs = 0
for scenario, run in SCENARIOS.items():
    if os.environ.get("ONLY", scenario) != scenario:
        continue
    slug = re.sub(r"\W+", "-", scenario)
    go, rust = run(f"{slug}-go", GO), run(f"{slug}-rust", RUST)
    diffs = []
    compare("", go, rust, diffs)
    nodes = [len(n["series"]) for n in go.get("contents", [])]
    print(f"{scenario}: {len(diffs)} differences; series per node: {nodes}, responses: {len(go.get('responses', []))}, metrics: {len(go.get('metrics', []))}")
    print("".join(f"{d}\n" for d in diffs[:40]), end="", flush=True)
    print({k: v for k, v in rust.items() if k not in ("responses", "metrics", "bottom metrics", "contents")}, flush=True)
    all_diffs += len(diffs)
if not all_diffs:
    shutil.rmtree(WORK)
print(f"{all_diffs} differences" + (f"; logs and data are in {WORK}" if all_diffs else ""))
sys.exit(1 if all_diffs else 0)
