#!/usr/bin/env python3
"""Runs two vmctl binaries against the same fake servers and compares their output and the requests they make.

  compare_esmctl.py <Go binary> <Rust binary> [filter]

The blocks come from Go's apptest directory below $VM_REF. The filter selects cases by substring.
"""
import collections, gzip, http.server, json, os, re, shutil, subprocess, sys, tempfile, threading, urllib.parse

sys.dont_write_bytecode = True  # keeps the source tree clean
from compare_help import renamed
from upstream import HOME

REF = os.path.expanduser(os.environ.get("VM_REF", f"{HOME}/VictoriaMetrics"))
APPTEST = f"{REF}/apptest/tests/testdata"
TESTDATA = os.path.join(os.path.dirname(os.path.abspath(__file__)), "../crates/esmctl/testdata")
BLOCKS = f"{TESTDATA}/tsdb/block"

INFLUX_SERIES = ["cpu,host=a,region=eu", "cpu,host=b", r"cpu,host=c\,\ d\=e", "mem", "nofields,x=y"]


def influx(params):
    q = params["q"][0]
    def result(*series):
        return json.dumps({"results": [{"statement_id": 0, "series": list(series)}]}) + "\n"
    if q == "show field keys":
        keys = [["usage", "float"], ["text", "string"], ["value", "integer"], ["on", "boolean"]]
        return result({"name": "cpu", "columns": ["fieldKey", "fieldType"], "values": keys},
                      {"name": "mem", "columns": ["fieldKey", "fieldType"], "values": keys[:1]})
    if q == "show tag keys":
        return (result({"name": "cpu", "columns": ["tagKey"], "values": [["host"]]}) +
                result({"name": "cpu", "columns": ["tagKey"], "values": [["region"]]}))
    if q.startswith("show series"):
        return result({"columns": ["key"], "values": [[s] for s in INFLUX_SERIES]})
    field = re.match(r'select "([^"]*)"', q)[1]
    if "broken" in params["db"][0] and field == "value":
        return result() + '{"results": fatal error\n'
    if field == "on":
        return result({"name": "x", "columns": ["time", "on"], "values": [["2020-01-01T00:00:00Z", True]]}) + result()
    points = [["2020-01-01T00:00:00.%03dZ" % i, [0.1 * i, i * 10**15, -i, 1e22 / 3][i % 4]] for i in range(8)]
    return "".join(result({"name": "x", "columns": ["time", field], "values": p}) for p in (points[:5], points[5:]))


def opentsdb(path, params):
    """There is never more than one tag or point in an object, as Go visits them in random order."""
    if path == "/api/suggest":
        return json.dumps(["sys.cpu", "Mem.free"] if params["q"][0] == "a" else [])
    if path == "/api/search/lookup":
        m = params["m"][0]
        return json.dumps({"type": "LOOKUP", "metric": m, "results": [
            {"metric": m, "tags": {"dc.host": "H1"}}, {"metric": m, "tags": {}}]})
    m = params["m"][0]
    if "H1" not in m:
        return "[]" if "cpu" in m else "not json"
    metric, tags = re.match(r"[^:]*:[^:]*:([^{]*)\{(.*)\}", m).groups()
    tags = dict(t.split("=") for t in tags.split(",") if t)
    t = int(params["start"][0]) // 1000 * 1000
    return json.dumps([{"metric": metric, "tags": tags, "aggregateTags": [], "dps": {str(t): 1.5}}])


def s3(handler, path, params):
    """Serves the blocks of the apptest as the bucket `bucket`."""
    if not handler.headers.get("Authorization", "").startswith("AWS4-HMAC-SHA256 Credential=AKID/"):
        return handler.respond(403, "<Error><Code>AccessDenied</Code><Message>denied</Message></Error>")
    root = f"{APPTEST}/mimir-tsdb/"
    key = urllib.parse.unquote(path.removeprefix("/bucket").lstrip("/"))
    if not key:
        prefix = params.get("prefix", [""])[0]
        keys = sorted(os.path.relpath(os.path.join(d, f), root) for d, _, files in os.walk(root) for f in files)
        contents = "".join(f"<Contents><Key>{k}</Key><Size>{os.path.getsize(root + k)}</Size></Contents>"
                           for k in keys if k.startswith(prefix))
        return handler.respond(200, f"<ListBucketResult><IsTruncated>false</IsTruncated>{contents}</ListBucketResult>",
                               Content_Type="application/xml")
    if not os.path.isfile(root + key):
        return handler.respond(404, "<Error><Code>NoSuchKey</Code><Message>missing</Message></Error>")
    data, status = open(root + key, "rb").read(), 200
    size = len(data)
    if m := re.match(r"bytes=(\d+)-(\d*)", handler.headers.get("Range", "")):
        data, status = data[int(m[1]):int(m[2] or size) + 1], 206
        return handler.respond(status, data, Content_Range=f"bytes {m[1]}-{int(m[1]) + len(data) - 1}/{size}")
    handler.respond(status, data)


class Server(http.server.ThreadingHTTPServer):
    def handle_error(self, *args):
        """The programs may close connections at any time."""


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def body(self):
        if self.headers.get("Transfer-Encoding") == "chunked":
            data = b""
            while size := int(self.rfile.readline(), 16):
                data += self.rfile.read(size)
                self.rfile.readline()
            self.rfile.readline()
            return data
        return self.rfile.read(int(self.headers.get("Content-Length") or 0))

    def respond(self, status, body=b"", **headers):
        body = body.encode() if isinstance(body, str) else body
        self.send_response(status)
        for name, value in headers.items():
            self.send_header(name.replace("_", "-"), value)
        if status != 204:
            self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def handle_any(self):
        data = self.body()
        url = urllib.parse.urlsplit(self.path)
        params = urllib.parse.parse_qs(url.query, keep_blank_values=True)
        if self.headers.get("Content-Encoding") == "gzip":
            data = gzip.decompress(data)
        server, path = self.server, url.path
        headers = sorted((k.lower(), v) for k, v in self.headers.items()
                         if k.lower() not in ("host", "content-length", "transfer-encoding", "connection"))
        if path.startswith("/bucket"):
            with server.lock:
                # The SDKs send different headers and parameters.
                server.requests.append((self.command, path, self.headers.get("Range", ""), b""))
            return s3(self, path, params)
        if path == "/push":
            with server.lock:
                server.pushed = dict(line.rsplit(" ", 1) for line in data.decode().splitlines())
                server.requests.append((self.command, self.path, str(headers), b""))
            return self.respond(204)
        is_import = path.endswith("/api/v1/import")
        with server.lock:
            server.count[path] += 1
            count = server.count[path]
            if is_import:
                # The batches depend on the timing.
                server.lines.update((self.path, str(headers), line) for line in data.splitlines())
            elif not path.endswith("/health"):
                shown = data if path.endswith("/import/native") else b""
                server.requests.append((self.command, self.path, str(headers), shown))
        if is_import or path.endswith("/import/native"):
            if "flaky" in self.path and count == 1:
                return self.respond(500, "try again")
            if "bad" in self.path:
                return self.respond(400, "cannot parse")
            return self.respond(204)
        if path.endswith("/health"):
            return self.respond(200, "OK")
        if path.endswith("/ping"):
            return self.respond(204)
        if path == "/query":
            return self.respond(200, influx(params), Content_Type="application/json", X_Influxdb_Version="1.8")
        if path in ("/api/suggest", "/api/search/lookup", "/api/query"):
            return self.respond(200, opentsdb(path, params))
        if path.endswith("/__name__/values"):
            names = [] if params["start"][0].startswith("2024-02") else ["foo", "b\"a r"]
            # Go visits the metrics in random order, which matters if one fails.
            names = names[:1] if "single" in params["match[]"][0] else names
            return self.respond(200, json.dumps({"status": "success", "data": names}))
        if path == "/admin/tenants":
            return self.respond(200, json.dumps({"status": "success", "data": ["0:0", "5:7"]}))
        if "/api/v1/export" in path:
            return self.respond(200, f"exported for {url.query}" * 5000)
        if path.endswith("/api/v1/read"):
            if "denied" in path:
                return self.respond(403, "no access")
            name = "stream_response" if "streamed" in self.headers["Content-Type"] else "read_response"
            return self.respond(200, open(f"{TESTDATA}/remoteread/{name}.bin", "rb").read())
        self.respond(404, "not found")

    do_GET = do_POST = do_HEAD = handle_any


def normalize(s):
    s = re.sub(r"\d{4}/\d\d/\d\d \d\d:\d\d:\d\d ", "", s)
    s = re.sub(r"^\S+Z\t(\w+)\t\S+\t", r"\1 ", s, flags=re.M)
    s = re.sub(r"info (build version|command-line flags).*\n", "", s)
    s = re.sub(r"\b[\d.]+(ns|µs|ms|s)\b", "<duration>", s)
    s = re.sub(r"finished in [\d.]+ seconds", "finished in <n> seconds", s)
    s = re.sub(r"(samples/s|bytes/s): .*;", r"\1: <n>;", s)
    s = re.sub(r"total bytes: .*;", "total bytes: <n>;", s)
    # The totals so far depend on which block is done first.
    s = re.sub(r"\| Total: .*", "| Total: <n>", s)
    # Depends on which worker gets a series.
    s = re.sub(r"import requests: \d+;", "import requests: <n>;", s)
    s = re.sub(r"will retry in .*", "will retry", s)
    s = re.sub(r"TS \d+|start=\d+|end=\d+", "<now>", s)
    # Only the last state of a progress bar is always the same.
    s = re.sub(r"(?:(?:\S.*: )?\d+ / \d+ \[.*\n)+(?=(?:\S.*: )?\d+ / \d+ \[)", "", s)
    s = re.sub(r"^\d+ / \d+ \[.*?p/s(?=[^\d])", "", s, flags=re.M)
    s = re.sub(r"Total: .*Speed: .*\n", "", s)
    s = s.replace("connect: connection refused", "Connection refused (os error 111)")
    s = re.sub(r"\[Worker \d+\]", "[Worker]", s)
    s = re.sub(r"(open|stat) \S+: (?=no such file)", "", s, flags=re.I)
    s = s.replace("no such file or directory", "No such file or directory (os error 2)")
    return s.replace("inappropriate ioctl for device", "Inappropriate ioctl for device (os error 25)")


def pushed_metrics(metrics):
    """The names of the metrics of vmctl, with the values which depend neither on the timing nor on the HTTP client."""
    varying = re.compile("duration|seconds|bytes|requests_total|idle|_conns?_|_conns|_dials_")
    return sorted({re.sub(',?vmrange="[^"]*"', "", name) if varying.search(name) else f"{name} {value}"
                   for name, value in metrics.items() if name.startswith("vmctl_")})


def run(binary, args, tz, rename=str):
    """The arguments may start with environment variables. `rename` changes the names in the output."""
    variables = dict(a.split("=", 1) for a in args if re.match(r"[A-Z_]+=", a))
    args = [a for a in args if not re.match(r"[A-Z_]+=", a)]
    server = Server(("127.0.0.1", PORT), Handler)
    server.lock, server.count = threading.Lock(), collections.Counter()
    server.pushed = {}
    server.lines, server.requests = collections.Counter(), []
    threading.Thread(target=server.serve_forever, daemon=True).start()
    try:
        with tempfile.TemporaryDirectory() as cwd:
            p = subprocess.run([binary, *args], cwd=cwd, stdin=subprocess.DEVNULL, capture_output=True, text=True,
                               start_new_session=True, timeout=60, 
                               env={"PATH": "/usr/bin", "TZ": tz, "TMPDIR": cwd, **variables})
            files = {f: open(os.path.join(cwd, f)).read().splitlines() for f in sorted(os.listdir(cwd))
                     if f.endswith(".state")}
            junk = [f for f in os.listdir(cwd) if not f.endswith(".state") and "sandbox" not in f]
    finally:
        server.shutdown()
        server.server_close()
    requests = collections.Counter((m, re.sub(r"(start|end)=1[6-9]\d{8,11}\b", "<now>", u), h, d)
                                   for m, u, h, d in server.requests)
    states = {f: [lines[0], *sorted(lines[1:])] for f, lines in files.items()}
    # The order of concurrent messages may change.
    return {"code": p.returncode, "out": normalize(rename(p.stdout).replace(cwd, "<tmp>")), "err": sorted(normalize(rename(p.stderr)).splitlines()),
            "lines": server.lines, "requests": requests, "states": states, "pushed": pushed_metrics(server.pushed), "files left": junk}


PORT = 18480
CREDENTIALS = tempfile.NamedTemporaryFile("w", suffix=".creds")
CREDENTIALS.write("[default]\naws_access_key_id = AKID\naws_secret_access_key = not-a-secret\nregion = us-east-1\n")
CREDENTIALS.flush()
VM = [f"--vm-addr=http://127.0.0.1:{PORT}", "--disable-progress-bar", "--vm-backoff-min-duration=1ms"]
NATIVE = ["vm-native", f"--vm-native-src-addr=http://127.0.0.1:{PORT}", "--vm-native-backoff-min-duration=1ms",
          "--vm-native-filter-time-start=2024-01-15T00:00:00Z", "--vm-native-filter-time-end=2024-03-05T00:00:00Z"]
DST = f"--vm-native-dst-addr=http://127.0.0.1:{PORT}"
PROM = ["prometheus", *VM, f"--prom-snapshot={BLOCKS}"]
SNAPSHOT = f"{APPTEST}/prometheus/snapshots/20250602T205846Z-7e03e43cf46dda03"
THANOS = ["thanos", *VM, f"--thanos-snapshot={APPTEST}/thanos-snapshot"]
MIMIR = ["mimir", *VM, "--mimir-filter-time-start=2024-12-01T00:00:00Z", "--mimir-filter-time-end=2024-12-31T23:59:59Z"]
S3 = ["--mimir-path=s3://bucket", f"--mimir-custom-s3-endpoint=http://127.0.0.1:{PORT}",
      f"--mimir-creds-file-path={CREDENTIALS.name}"]
INFLUX = ["influx", *VM, f"--influx-addr=http://127.0.0.1:{PORT}"]
OTSDB = ["opentsdb", *VM, f"--otsdb-addr=http://127.0.0.1:{PORT}/", "--otsdb-filters=a,b", "--otsdb-retentions=sum-1m-avg:1h:4h"]
READ = ["remote-read", *VM, "--remote-read-filter-time-start=2024-01-30T00:00:00Z", "--remote-read-step-interval=day",
        "--remote-read-filter-time-end=2024-02-02T03:04:05+03:00"]
READ_SRC = f"--remote-read-src-addr=http://127.0.0.1:{PORT}"
# A tenant whose block has tombstones.
BUCKET = tempfile.TemporaryDirectory()
BLOCK_ID = "01MAWJFYP4W1WEYEN55EVBERRN"
shutil.copytree(f"{BLOCKS}/{BLOCK_ID}", f"{BUCKET.name}/tenant/{BLOCK_ID}")
with gzip.open(f"{BUCKET.name}/tenant/bucket-index.json.gz", "wt") as f:
    json.dump({"version": 1, "blocks": [{"block_id": BLOCK_ID, "min_time": 1699999200018, "max_time": 1700001990981,
                                         "segments_format": "1b6d", "segments_num": 1, "uploaded_at": 1}]}, f)
PUSH = [f"--pushmetrics.url=http://127.0.0.1:{PORT}/push", "--pushmetrics.extraLabel=job=\"x\"", "--pushmetrics.interval=1h"]
CASES = {
    "prometheus": PROM,
    "prometheus apptest": ["prometheus", *VM, f"--prom-snapshot={SNAPSHOT}"],
    "prometheus filters": [*PROM, "--prom-filter-label=job", "--prom-filter-label-value=a",
                           "--prom-filter-time-start=2023-11-14T22:03:20Z", "--prom-filter-time-end=2023-11-14T22:20:00+00:00"],
    "prometheus other time": [*PROM, "--prom-filter-time-end=2020-01-01T00:00:00Z"],
    "prometheus bad time": [*PROM, "--prom-filter-time-end=2020"],
    "prometheus no blocks": ["prometheus", *VM, "--prom-snapshot=/usr"],
    "prometheus missing": ["prometheus", *VM, "--prom-snapshot=/nonexistent"],
    "prometheus account": [*PROM, "--vm-account-id=3:4", "--vm-extra-label=a=b", "--vm-user=u", "--vm-password=p"],
    "prometheus batches": [*PROM, "--vm-batch-size=100", "--vm-concurrency=5", "--vm-compress=false"],
    "prometheus rounded": [*PROM, "--vm-significant-figures=3", "--vm-headers=A: b^^c:d"],
    "prometheus digits": [*PROM, "--vm-round-digits=1", "--vm-bearer-token=t"],
    "prometheus flaky": [*PROM, "--vm-extra-label=x=flaky", "--vm-concurrency=1"],
    "prometheus rejected": [*PROM, "--vm-extra-label=x=bad", "--vm-backoff-retries=2", "--vm-concurrency=1"],
    "prometheus rejected verbose": [*PROM, "--vm-extra-label=x=bad", "--vm-backoff-retries=1", "--vm-concurrency=1", "--verbose"],
    "prometheus with bars": [a for a in PROM if a != "--disable-progress-bar"],
    "thanos": THANOS,
    "thanos types": [*THANOS, "--thanos-aggr-types=sum,counter", "--thanos-concurrency=3"],
    "thanos unknown type": [*THANOS, "--thanos-aggr-types=avg"],
    "thanos time": [*THANOS, "--thanos-filter-time-start=2025-01-01T00:20:00Z", "--thanos-filter-label=__name__"],
    "thanos raw": ["thanos", *VM, f"--thanos-snapshot={BLOCKS}"],
    "thanos missing": ["thanos", *VM, "--thanos-snapshot=/nonexistent"],
    "mimir": [*MIMIR, f"--mimir-path=fs://{APPTEST}/mimir-tsdb", "--mimir-tenant-id=anonymous"],
    "mimir no index": [*MIMIR, f"--mimir-path=fs://{APPTEST}/mimir-tsdb"],
    "mimir tombstones": ["mimir", *VM, "--mimir-filter-time-start=2023-11-01T00:00:00Z", "--mimir-tenant-id=tenant",
                         "--mimir-filter-time-end=2023-12-01T00:00:00Z", f"--mimir-path=fs://{BUCKET.name}"],
    "mimir s3": [*MIMIR, *S3, "--mimir-tenant-id=anonymous"],
    "mimir s3 no index": [*MIMIR, *S3, "--mimir-tenant-id=other"],
    "mimir relative": [*MIMIR, "--mimir-path=fs://a"],
    "influx": [*INFLUX, "--influx-database=db", "--influx-user=u", "--influx-password=p"],
    "influx options": [*INFLUX, "--influx-database=db", "--influx-skip-database-label", "--influx-measurement-field-separator=:",
                       "--influx-prometheus-mode", "--influx-chunk-size=7", "--influx-retention-policy=",
                       "--influx-filter-series=from cpu where a='b'", "--influx-filter-time-start=2020-01-01T00:00:00Z"],
    "influx broken": [*INFLUX, "--influx-database=broken"],
    "influx path": [*INFLUX[:-1], f"--influx-addr=http://127.0.0.1:{PORT}/base/", "--influx-database=db"],
    "opentsdb": OTSDB,
    "opentsdb options": [*OTSDB, "--otsdb-normalize", "--otsdb-msecstime", "--otsdb-hard-ts-start=1700000000000", "--otsdb-query-limit=5"],
    "opentsdb nothing": [*OTSDB[:-2], "--otsdb-filters=b", OTSDB[-1]],
    "remote-read": [*READ, READ_SRC, "--remote-read-user=u", "--remote-read-password=p", "--remote-read-headers=X-A: b"],
    "remote-read stream": [*READ, READ_SRC, "--remote-read-use-stream", "--remote-read-filter-time-reverse"],
    "remote-read path": [*READ, READ_SRC + "/a/api/v1/read", "--remote-read-disable-path-append"],
    "remote-read denied": [*READ, READ_SRC + "/denied"],
    "remote-read missing": [*READ, READ_SRC + "/x", "--remote-read-disable-path-append"],
    "native": [*NATIVE, DST],
    "native week": [*NATIVE, DST, "--vm-native-step-interval=week", "--vm-native-filter-time-reverse", "--vm-concurrency=4"],
    "native json": [*NATIVE, DST, "--vm-native-disable-binary-protocol", "--vm-extra-label=a=b", "--vm-extra-label=c=d"],
    "native single": [*NATIVE, DST, "--vm-native-disable-per-metric-migration", "--vm-native-step-interval="],
    "native tenants": [*NATIVE, DST, "--vm-intercluster", "--vm-native-src-headers=a:b"],
    "native flaky": [*NATIVE, DST, "--vm-extra-label=x=flaky", "--vm-concurrency=1", "--vm-native-step-interval=",
                     "--vm-native-filter-match=single"],
    "native rejected": [*NATIVE, DST, "--vm-extra-label=x=bad", "--vm-concurrency=1", "--vm-native-backoff-retries=2",
                        "--vm-native-filter-match=single"],
    "env vm": ["VM_USERNAME=eu", "VM_PASSWORD=ep", *PROM],
    "env vm and flag": ["VM_USERNAME=eu", "VM_PASSWORD=ep", *PROM, "--vm-user=u"],
    "env vm empty": ["VM_USERNAME=", "VM_PASSWORD=ep", *PROM],
    "env vm and empty flag": ["VM_USERNAME=eu", "VM_PASSWORD=ep", *PROM, "--vm-user="],
    "env influx": ["INFLUX_USERNAME=eu", "INFLUX_PASSWORD=ep", *INFLUX, "--influx-database=db"],
    "env remote-read": ["REMOTE_READ_USERNAME=eu", "REMOTE_READ_PASSWORD=ep", *READ, READ_SRC],
    "env native": ["VM_NATIVE_SRC_USERNAME=a", "VM_NATIVE_SRC_PASSWORD=b", "VM_NATIVE_DST_USERNAME=c",
                   "VM_NATIVE_DST_PASSWORD=d", *NATIVE, DST],
    **{f"env help {mode}": ["VM_USERNAME=eu", "VM_PASSWORD=ep", "INFLUX_USERNAME=eu", "INFLUX_PASSWORD=ep",
                            "REMOTE_READ_USERNAME=eu", "REMOTE_READ_PASSWORD=ep", "VM_NATIVE_SRC_USERNAME=eu",
                            "VM_NATIVE_SRC_PASSWORD=ep", "VM_NATIVE_DST_USERNAME=eu", "VM_NATIVE_DST_PASSWORD=ep", mode, "--help"]
       for mode in ("prometheus", "influx", "remote-read", "vm-native")},
    "push prometheus": [*PROM, *PUSH],
    "push rejected": [*PROM, *PUSH, "--vm-extra-label=x=bad", "--vm-backoff-retries=2", "--vm-concurrency=1"],
    "push thanos": [*THANOS, *PUSH],
    "push mimir": [*MIMIR, *PUSH, f"--mimir-path=fs://{APPTEST}/mimir-tsdb", "--mimir-tenant-id=anonymous"],
    "push influx": [*INFLUX, *PUSH, "--influx-database=db"],
    "push opentsdb": [*OTSDB, *PUSH],
    "push remote-read": [*READ, *PUSH, READ_SRC],
    "push native": [*NATIVE, *PUSH, DST],
    "native match": [*NATIVE, DST, '--vm-native-filter-match={a="b" or c!~"d\\\\."}', "--disable-progress-bar"],
}


def show(v):
    if isinstance(v, collections.Counter):
        return sorted(f"{n} x {k}" for k, n in v.items())
    return v if isinstance(v, list) else str(v).splitlines()


def main():
    go, rust, pattern = sys.argv[1], sys.argv[2], (sys.argv[3:] or [""])[0]
    failed = 0
    for name, args in CASES.items():
        if pattern not in name:
            continue
        a, b = run(os.path.abspath(go), args, "Europe/Berlin", renamed), run(os.path.abspath(rust), args, "Europe/Berlin")
        diffs = [k for k in a if a[k] != b[k]]
        failed += bool(diffs)
        print("ok  " if not diffs else "FAIL", name, f"(exit code {a['code']}, {sum(a['lines'].values())} lines, "
              f"{sum(a['requests'].values())} other requests)")
        for k in diffs:
            x, y = show(a[k]), show(b[k])
            only = [(sign, line) for sign, p, q in (("- ", x, y), ("+ ", y, x)) for line in p if line not in q]
            print(f"  {k}:", *(sign + line[:600] for sign, line in only[:12] or [("", "the order or the number differs")]), sep="\n    ")
    sys.exit(1 if failed else 0)


main()
