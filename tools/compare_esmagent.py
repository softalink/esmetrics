#!/usr/bin/env python3
"""Compare the Rust vmagent with Go's: responses to clients, the data sent to remote storage, metrics and queues.

Usage: compare_esmagent.py --rust <vmagent> --go <vmagent> [--storage <victoria-metrics>] [--keep] [scenario...]

In every scenario both programs get the same flags and requests. Each writes to its own servers of --storage, whose exports are
compared. Then the queues are checked: each program opens the queue left by the other one and sends its contents.
"""
import argparse, collections, json, os, re, shutil, signal, subprocess, sys, tempfile, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from compare_help import renamed
import compare_payloads as payloads
import compare_responses as base
import own_pages
from upstream import HOME, VERSION

EXPORT = {"match[]": '{__name__!=""}', "start": 0, "end": 4000000000, "reduce_mem_usage": 1}

RELABEL = """
- action: labeldrop
  regex: "dropped.*"
- target_label: global
  replacement: "yes"
- if: '{__name__=~"rw_.*"}'
  source_labels: [__name__, 'job']
  separator: ";"
  target_label: joined
"""
URL_RELABEL = """
- source_labels: [__name__]
  regex: '(vmj|in1).*'
  action: drop
  modulus: 0x10
- {target_label: per_url, replacement: '1'}
"""
STREAM_AGGR = """
- match: '{__name__=~"vmj.*|in1.*"}'
  interval: 1s
  outputs: [count_samples]
"""
# The flags; the names of the files in {} are replaced with their paths. "urls" is the number of the remote storages.
SCENARIOS = {
    "default": dict(urls=1, flags=[]),
    "prom-proto": dict(urls=1, flags=["-remoteWrite.forcePromProto", "-remoteWrite.roundDigits=1", "-remoteWrite.label=dc=x",
                                      "-remoteWrite.label=job=global", "-sortLabels"]),
    "relabel": dict(urls=2, flags=["-remoteWrite.relabelConfig={relabel}", "-remoteWrite.urlRelabelConfig=,{url_relabel}",
                                   "-usePromCompatibleNaming", "-remoteWrite.significantFigures=3"]),
    "shard": dict(urls=3, flags=["-remoteWrite.shardByURL", "-remoteWrite.shardByURLReplicas=2"]),
    "shard-labels": dict(urls=3, flags=["-remoteWrite.shardByURL", "-remoteWrite.shardByURL.labels=__name__"]),
    "obfuscate": dict(urls=2, flags=["-remoteWrite.obfuscateLabels=job^^instance,host", "-remoteWrite.disableMetadata=true,false"]),
    "mdx": dict(urls=1, flags=["-remoteWrite.mdx.enable", "-mdx.label=job=vm"]),
    "limits": dict(urls=1, flags=["-maxLabelsPerTimeseries=3", "-maxLabelValueLen=12", "-remoteWrite.maxRowsPerBlock=7"]),
    "tenants": dict(urls=1, flags=["-enableMultitenantHandlers"]),
    "streamaggr": dict(urls=1, flags=["-remoteWrite.streamAggr.config={stream_aggr}", "-remoteWrite.streamAggr.dropInput"]),
}
LISTENERS = {**base.LISTENERS, "http": r'started server at http://(\S+?)/'}
PAGES = ["/", "/ready", "/config", "/api/v1/status/config", "/targets", "/service-discovery", "/api/v1/targets", "/api/v1/targets?state=any",
         "/remotewrite-relabel-config", "/api/v1/status/remotewrite-relabel-config", "/remotewrite-url-relabel-config",
         "/api/v1/status/remotewrite-url-relabel-config", "/metric-relabel-debug", "/metric-relabel-debug?format=json",
         "/metric-relabel-debug?url_relabel_configs_index=1&reload_url_relabel_configs=1", "/target-relabel-debug", "/target_response",
         "/static/css/bootstrap.min.css", "/static", "/static/css/", "/static/foo", "/foo", "/api/v1/write?get_vm_proto_version=1",
         "/influx/query", "/query", "/influx/health", "/influx/ping", "/newrelic", "/newrelic/inventory/deltas", "/datadog/api/v1/validate",
         "/datadog/api/v1/validate/", "/datadog/api/v1/check_run", "/datadog/intake", "/datadog/api/v1/metadata", "/health", "/insert/0/foo",
         "/insert/foo/prometheus", "/insert/a:b/prometheus", "/select/0/foo", "/insert/0/influx/query", "/insert/0/influx/health",
         "/insert/0/influx/ping", "/insert/0/newrelic", "/insert/0/newrelic/inventory/deltas", "/insert/0/datadog/api/v1/validate/",
         "/insert/multitenant/datadog/intake", "/insert/1:2/datadog/api/v1/metadata", "/insert/0/datadog/api/v1/check_run", "//config",
         "/prometheus/config", "/prometheus/targets", "/-/healthy", "/robots.txt", "/favicon.ico"]
MASKS = [(rb"(vmagent-20\d{6}-\d+|esmagent-esmetrics-[\d.]+)-tags-%s[-\w]*" % re.escape(VERSION).encode(), b"VERSION"), (rb'"timestamp": ?\d+', b"TS")]


class Storage(base.Server):
    """Go's victoria-metrics as the remote storage."""


class Agent(base.Server):
    def __init__(self, name, binary, work, flags):
        self.name, self.data = name, os.path.join(work, f"queue-{name}")
        self.log_path = os.path.join(work, f"{name}.log")
        self.start(binary, flags)

    def start(self, binary, flags):
        self.addr = {"influx": f"127.0.0.1:{base.free_port()}", "opentsdbhttp": f"127.0.0.1:{base.free_port()}"}
        self.addr["influx-udp"] = self.addr["influx"]
        args = [binary, f"-remoteWrite.tmpDataPath={self.data}", "-httpListenAddr=127.0.0.1:0", "-graphiteListenAddr=127.0.0.1:0",
                "-opentsdbListenAddr=127.0.0.1:0", f"-influxListenAddr={self.addr['influx']}",
                f"-opentsdbHTTPListenAddr={self.addr['opentsdbhttp']}", *flags]
        with open(self.log_path, "a") as log:
            start = log.tell()
            self.proc = base.osproc.start(args, stdout=log, stderr=log)
        self.local = base.threading.local()
        for _ in range(300):
            with open(self.log_path) as f:
                f.seek(start)
                log = f.read()
            found = {k: re.search(r, log) for k, r in LISTENERS.items()}
            if all(found.values()):
                self.addr |= {k: m[1] for k, m in found.items()}
                return
            if self.proc.poll() is not None:
                break
            time.sleep(0.1)
        self.stop()
        raise SystemExit(f"{self.name} did not start:\n{log}")

    def metrics(self):
        """Returns the values by name."""
        lines = self.request("/metrics")[2].decode().splitlines()
        with open(self.log_path + ".metrics", "w") as f:
            f.write("\n".join(lines))
        return dict(l.rsplit(" ", 1) for l in lines if l and not l.startswith("#"))

    def wait_until_sent(self):
        time.sleep(2.2)  # -remoteWrite.flushInterval with jitter
        for _ in range(100):
            m = self.metrics()
            if all(float(v) == 0 for k, v in m.items() if k.startswith("vmagent_remotewrite_pending_")):
                return time.sleep(1.1)  # the page is cached for a second
            time.sleep(0.1)


class Report:
    def __init__(self):
        self.equal, self.differences = 0, []

    def check(self, what, go, rust):
        if go == rust:
            self.equal += 1
            return
        self.differences.append(what)
        show = lambda v: v if len(v) < 700 else v[:700] + "..."
        if isinstance(go, (set, frozenset)):
            print(f"DIFF {what}\n  only go:   {show(str(sorted(go - rust)))}\n  only rust: {show(str(sorted(rust - go)))}")
        else:
            print(f"DIFF {what}\n  go:   {show(str(go))}\n  rust: {show(str(rust))}")


def mask(response, agent):
    status, headers, body = response
    for pattern, replacement in MASKS:
        body = re.sub(pattern, replacement, body)
    for listener, addr in agent.addr.items():
        body = body.replace(addr.encode(), listener.encode())
    return status, headers.get("Content-Type"), headers.get("Location"), own_pages.mask(body)


def export(storage):
    storage.flush()
    _, _, body = storage.request("/api/v1/export", EXPORT)
    # Every block of a series is on its own line.
    samples = collections.defaultdict(list)
    for line in body.splitlines():
        s = json.loads(line)
        samples[json.dumps(s["metric"], sort_keys=True)] += zip(s["timestamps"], map(str, s["values"]))
    series = {(metric, str(sorted(s))) for metric, s in samples.items()}
    _, _, metadata = storage.request("/api/v1/metadata")
    return series, json.dumps(json.loads(metadata).get("data"), sort_keys=True)


def metric_names(metrics):
    """The names the programs can share: without those of the Go runtime and of values which depend on timing."""
    skipped = r'go_|process_|vm_app_version|flag\{|.*vmrange=|vm_log_messages_total|.*status_code="|.*quantile='
    return {mask_name(k) for k in metrics if not re.match(skipped, k)}


def mask_name(name):
    name = re.sub(r"/queue-(go|rust)\"", '/queue"', name)
    name = name.replace(r"\\", "/")  # paths on Windows
    name = re.sub(r'(path="[^"]*)queue-(go|rust)(/persistent-queue/\d+_)[0-9A-F]{16}', r"\1\3HASH", name)
    name = re.sub(r'(path="[^"]*)queue-(go|rust)"', r'\1queue"', name)
    return re.sub(r"127\.0\.0\.1:\d+", "ADDR", name)


# Series of VictoriaMetrics services and of another one, for the mdx scenario.
SERVICES = "\n".join(f"{m} 1 {payloads.T}" for m in (
    'vm_app_version{job="a",instance="1"}', 'up{job="a",instance="1"}', 'up{job="a",instance="2"}', 'up{job="vm",instance="3"}',
    'foo{job="b",instance="4",victoriametrics_app="true"}', 'cardinality_estimate{job="a",instance="1"}', 'bar{job="b"}')).encode()


def send_all(agents, report, scenario, prefix=""):
    for name, path, body, headers in [*payloads.ingestion(), ("services", "/api/v1/import/prometheus", SERVICES, {})]:
        if prefix:
            if path.startswith("opentsdbhttp:"):
                path = path.replace("opentsdbhttp:", f"opentsdbhttp:{prefix}/opentsdb")
            else:
                path = prefix + ("" if re.match(r"/(datadog|influx|newrelic|opentelemetry|zabbix)", path) else "/prometheus") + path
        go, rust = (mask(a.request(path, None, body, "POST", headers), a) for a in agents)
        report.check(f"{scenario}: {name} {path}", go, rust)
    if not prefix:
        for _, listener, net, data in payloads.line_protocols():
            for a in agents:
                a.send_raw(listener, net, data)


def run(scenario, a, work, report):
    spec = SCENARIOS[scenario]
    files = {"relabel": RELABEL, "url_relabel": URL_RELABEL, "stream_aggr": STREAM_AGGR}
    for name, text in files.items():
        files[name] = os.path.join(work, name + ".yml")
        with open(files[name], "w") as f:
            f.write(text)
    storages, agents = [], []
    try:
        for name, binary in (("go", a.go), ("rust", a.rust)):
            storages.append([Storage(f"storage-{name}-{i}", a.storage, work) for i in range(spec["urls"])])
            urls = [f"-remoteWrite.url=http://{s.addr['http']}/api/v1/write" for s in storages[-1]]
            agents.append(Agent(name, binary, work, urls + [f.format(**files) for f in spec["flags"]]))
        send_all(agents, report, scenario)
        if scenario == "tenants":
            for prefix in ("/insert/0", "/insert/12:34", "/insert/multitenant", "/insert"):
                send_all(agents, report, scenario, prefix)
        for path in PAGES:
            go, rust = (mask(x.request(path), x) for x in agents)
            report.check(f"{scenario}: GET {path}", go, rust)
        for x in agents:
            x.wait_until_sent()
        for i, (go, rust) in enumerate(zip(*storages)):
            (go, go_meta), (rust, rust_meta) = export(go), export(rust)
            if "shard" in scenario:
                continue  # compared below, as the shards depend on the ports
            if scenario == "streamaggr":  # the timestamps are the current time
                go, rust = ({s[0] for s in x} for x in (go, rust))
            report.check(f"{scenario}: data in storage {i} ({len(go)} series)", go, rust)
            report.check(f"{scenario}: metadata in storage {i}", go_meta, rust_meta)
        if "shard" in scenario:
            merged = [sorted(s for x in side for s in export(x)[0]) for side in storages]
            report.check(f"{scenario}: data in all storages ({len(merged[0])} series)", *merged)
        go, rust = (x.metrics() for x in agents)
        report.check(f"{scenario}: metric names", metric_names(go), metric_names(rust))
        counted = r"vmagent_(tenant_)?(rows|metadata)_inserted|vmagent_inserted|vmagent_tenant|vm_rows_|vmagent_http_|vm_http_.*newrelic|vmagent_.*(dropped|before_relabel)|vm_protoparser_rows"
        values = [{f"{mask_name(k)} {v}" for k, v in m.items() if re.match(counted, k) and "status_code" not in k
                   and "promscrape" not in k}  # the page for debugging of target relabeling parses the metric once more
                  for m in (go, rust)]
        report.check(f"{scenario}: values of counters", *values)
        if scenario == "default":
            check_queues(a, agents, storages, work, report)
    finally:
        for s in agents + [s for side in storages for s in side]:
            code = s.stop()
            report.check(f"{scenario}: exit code of {s.name}", 0, code)


def check_queues(a, agents, storages, work, report):
    """Each program sends what the other one has left in its queue on disk."""
    binaries = [a.go, a.rust]
    dead = f"http://127.0.0.1:{base.free_port()}/api/v1/write"
    rows = lambda i: b"".join(b'queued{writer="%d",i="%d"} %d %d\n' % (i, n, n, payloads.T + n) for n in range(3000))
    for i, x in enumerate(agents):
        x.stop()
        x.start(binaries[i], [f"-remoteWrite.url={dead}", "-remoteWrite.retryMaxInterval=1s"])
        report.check(f"queue: ingestion into {x.name}", 204, x.request("/api/v1/import/prometheus", None, rows(i))[0])
        time.sleep(2)
        report.check(f"queue: exit code of {x.name}", 0, x.stop())
    report.check("queue: directories", *(set(os.listdir(os.path.join(x.data, "persistent-queue"))) for x in agents))
    port = int(dead.split(":")[2].split("/")[0])
    for i, x in enumerate(agents):
        storage = storages[i][0]
        storage.stop()
        # The name of the queue has the hash of the URL, so the storage moves to that address.
        proc = base.osproc.start([a.storage, f"-storageDataPath={storage.data}", "-retentionPeriod=100y", f"-httpListenAddr=127.0.0.1:{port}"],
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        storage.proc, storage.addr["http"], storage.local = proc, f"127.0.0.1:{port}", base.threading.local()
        time.sleep(2)
        x.start(binaries[1 - i], [f"-remoteWrite.url={dead}"])
        x.wait_until_sent()
        storage.flush()
        body = storage.request("/api/v1/export", {**EXPORT, "match[]": f'queued{{writer="{i}"}}'})[2]
        report.check(f"queue: rows written by {x.name}, sent by the other one", 3000, len(body.splitlines()))
        x.stop()
        storage.stop()


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--go", required=True)
    p.add_argument("--rust", required=True)
    p.add_argument("--storage", default=f"{HOME}/release/victoria-metrics-prod")
    p.add_argument("--work", help="parent of the temporary directory (default: the system one)")
    p.add_argument("--keep", action="store_true", help="keep the data and logs")
    p.add_argument("scenarios", nargs="*", default=list(SCENARIOS))
    a = p.parse_args()
    a.go, a.rust, a.storage = map(os.path.realpath, (a.go, a.rust, a.storage))
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    report = Report()
    go, rust = (subprocess.run([b, "-help"], capture_output=True, text=True).stdout for b in (a.go, a.rust))
    report.check("-help", renamed(go), rust)
    for scenario in a.scenarios:
        work = tempfile.mkdtemp(prefix=f"compare-vmagent-{scenario}-", dir=a.work)
        try:
            run(scenario, a, work, report)
        finally:
            print(f"{scenario}: done" + (f", files in {work}" if a.keep else ""), flush=True)
            if not a.keep:
                shutil.rmtree(work, ignore_errors=True)
    print(f"{report.equal} checks equal, {len(report.differences)} differ")
    sys.exit(bool(report.differences))


if __name__ == "__main__":
    main()
