#!/usr/bin/env python3
"""Compare the responses of two single-node binaries, Go and Rust, byte for byte.

Both servers start with empty data directories and get the same requests:
  tsbs       load a TSBS data set, compare its export and the responses to all its queries
  protocols  send the same samples over every ingestion protocol, compare responses and exports
  requests   compare a broad set of query, metadata, status and graphite requests

Only what differs between two runs of the Go binary is masked (see `mask`); pass the Go binary as
--rust too in order to check that. Lines of exports are sorted, since parallel workers write them.
A difference in the order of series only is reported separately. Exits with 1 on differences.
"""
import argparse, collections, concurrent.futures, http.client, http.server, json, os, re, shutil, socket
import subprocess, sys, tempfile, threading, time
from urllib.parse import urlencode

sys.dont_write_bytecode = True  # keeps the source tree clean
sys.path.append(os.path.join(os.path.dirname(os.path.abspath(__file__)), "../bench"))
import compare_payloads as payloads
import own_pages
import osproc
from upstream import HOME

LISTENERS = {
    "http": r"started server at http://(\S+?)/",
    "graphite": r'started TCP Graphite server at "(\S+?)"',
    "graphite-udp": r'started UDP Graphite server at "(\S+?)"',
    "opentsdb": r'started TCP OpenTSDB collector at "(\S+?)"',
    "opentsdb-udp": r'started UDP OpenTSDB collector at "(\S+?)"',
}


def free_port():
    """A port free for both TCP and UDP, for the servers which don't log the port they got."""
    while True:
        with socket.socket() as tcp, socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
            tcp.bind(("127.0.0.1", 0))
            try:
                udp.bind(tcp.getsockname())
                return tcp.getsockname()[1]
            except OSError:
                continue


class Server:
    def __init__(self, name, binary, work):
        self.name, self.data = name, os.path.join(work, f"data-{name}")
        self.log_path = os.path.join(work, f"{name}.log")
        self.addr = {"influx": f"127.0.0.1:{free_port()}", "opentsdbhttp": f"127.0.0.1:{free_port()}"}
        self.addr["influx-udp"] = self.addr["influx"]
        args = [binary, f"-storageDataPath={self.data}", "-retentionPeriod=100y", "-httpListenAddr=127.0.0.1:0",
                "-graphiteListenAddr=127.0.0.1:0", "-opentsdbListenAddr=127.0.0.1:0",
                f"-influxListenAddr={self.addr['influx']}", f"-opentsdbHTTPListenAddr={self.addr['opentsdbhttp']}"]
        with open(self.log_path, "w") as log:
            self.proc = osproc.start(args, stdout=log, stderr=log)
        self.local = threading.local()
        for _ in range(300):
            log = open(self.log_path).read()
            found = {k: re.search(r, log) for k, r in LISTENERS.items()}
            if all(found.values()):
                self.addr |= {k: m[1] for k, m in found.items()}
                return
            if self.proc.poll() is not None:
                break
            time.sleep(0.1)
        self.stop()
        raise SystemExit(f"{name} did not start:\n{open(self.log_path).read()}")

    def request(self, path, args=None, body=None, method=None, headers=None):
        """Returns (status, selected headers, body)."""
        listener, sep, rest = path.partition(":")
        listener, path = (listener, rest) if sep and listener in self.addr else ("http", path)
        if args:
            path += "?" + urlencode(args, doseq=True)
        method = method or ("GET" if body is None else "POST")
        conns = self.local.__dict__.setdefault("conns", {})
        for attempt in (0, 1):
            conn = conns.get(listener) or http.client.HTTPConnection(self.addr[listener], timeout=300)
            conns[listener] = conn
            try:
                conn.request(method, path, body, headers or {})
                r = conn.getresponse()
                data = r.read()
                return r.status, {h: r.headers.get(h) for h in ("Content-Type", "Location", "Allow")}, data
            except (http.client.HTTPException, OSError) as e:
                # The server may close an idle connection.
                conns.pop(listener).close()
                if attempt:
                    return 0, {}, repr(e).encode()

    def write_url(self):
        return f"http://{self.addr['http']}/write"

    def flush(self):
        self.request("/internal/force_flush", method="POST")

    def send_raw(self, listener, net, data):
        host, port = self.addr[listener if net == "tcp" else listener + "-udp"].split(":")
        if net == "udp":
            with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
                s.sendto(data, (host, int(port)))
            return
        with socket.create_connection((host, int(port))) as s:
            s.sendall(data)
            s.shutdown(socket.SHUT_WR)
            s.settimeout(10)
            s.recv(1)  # the server closes the connection after handling it

    def stop(self):
        if self.proc.poll() is None:
            osproc.interrupt(self.proc)
        return self.proc.wait(300)


def mask(body):
    """Hides what depends on the time and the ports."""
    body = re.sub(rb'("executionTimeMsec":)\d+', rb"\1N", body)
    body = re.sub(rb"127\.0\.0\.1:\d+", b"127.0.0.1:PORT", body)
    body = re.sub(rb'("(?:lastQueryRequestTimestamp|lastRequestTimestamp|statsCollectedSince)":)\d+', rb"\1N", body)
    body = re.sub(rb"(Version )[^<]*", rb"\1V", body)
    return own_pages.mask(re.sub(rb"\d{14}-[0-9A-F]{16}", b"SNAPSHOT", body))


def canonical(body):
    """The body regardless of the order of the series."""
    try:
        v = json.loads(body)
    except ValueError:
        return sorted(body.splitlines())
    def order(x):
        if isinstance(x, dict):
            return {k: order(y) for k, y in x.items()}
        return sorted((order(y) for y in x), key=lambda y: json.dumps(y, sort_keys=True)) if isinstance(x, list) else x
    return order(v)


class Report:
    def __init__(self, work):
        self.counts, self.lock = collections.Counter(), threading.Lock()
        self.diff_dir = os.path.join(work, "diffs")
        os.makedirs(self.diff_dir)

    def check(self, section, what, go, rust, unordered=False):
        go, rust = ((s, h, mask(b)) for s, h, b in (go, rust))
        if unordered:
            go, rust = ((s, h, b"\n".join(sorted(b.split(b"\n")))) for s, h, b in (go, rust))
        if go == rust:
            kind = "equal"
        elif go[:2] == rust[:2] and canonical(go[2]) == canonical(rust[2]):
            kind = "order differs"
        else:
            kind = "DIFFERENT"
        with self.lock:
            self.counts[section, kind] += 1
            if kind == "equal":
                return
            n = sum(c for (_, k), c in self.counts.items() if k != "equal")
            for side, r in (("go", go), ("rust", rust)):
                with open(os.path.join(self.diff_dir, f"{n:04}-{side}"), "wb") as f:
                    f.write(f"{what}\n{r[0]} {r[1]}\n".encode() + r[2])
            if n <= 200:
                i = next((i for i, (a, b) in enumerate(zip(go[2], rust[2])) if a != b), min(len(go[2]), len(rust[2])))
                print(f"{kind} #{n:04} [{section}] {what[:200]}")
                for side, r in (("go  ", go), ("rust", rust)):
                    print(f"    {side} {r[0]} {r[1].get('Content-Type')} len={len(r[2])} @{i}: {r[2][max(0, i - 60):i + 140]!r}")

    def finish(self):
        for (section, kind), n in sorted(self.counts.items()):
            print(f"{section:12} {kind:14} {n}")
        return 1 if any(kind == "DIFFERENT" for _, kind in self.counts) else 0


class Pair:
    """The two servers, getting every request at the same time."""

    def __init__(self, go, rust, report):
        self.servers, self.report = (go, rust), report
        self.pool = concurrent.futures.ThreadPoolExecutor(2)

    def both(self, f):
        return list(self.pool.map(f, self.servers))

    def compare(self, section, what, *args, unordered=False, **kwargs):
        go, rust = self.both(lambda s: s.request(*args, **kwargs))
        self.report.check(section, what, go, rust, unordered)


def capture_queries(tools, dataset, query_type):
    """The requests TSBS makes for a file of queries, which only TSBS can decode."""
    captured = []

    class Handler(http.server.BaseHTTPRequestHandler):
        protocol_version, disable_nagle_algorithm = "HTTP/1.1", True

        def do_GET(self):
            body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
            captured.append((self.command, self.path, body or None, self.headers.get("Content-Type")))
            data = b'{"status":"success","data":{"resultType":"matrix","result":[]}}'
            self.send_response(200)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)

        do_POST = do_GET

        def log_message(self, *args):
            pass

    httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    subprocess.run([f"{tools}/tsbs_run_queries_victoriametrics", f"--file={dataset}/q-{query_type}.dat", "--workers=1",
                    f"--urls=http://127.0.0.1:{httpd.server_port}", "--print-interval=0"], check=True, capture_output=True)
    httpd.shutdown()
    httpd.server_close()
    return captured


def run_tsbs(pair, a):
    def load(s):
        # One worker, so both servers create the series in the same order.
        subprocess.run([f"{a.tools}/tsbs_load_victoriametrics", f"--file={a.dataset}/load.influx", "--workers=1",
                        f"--urls={s.write_url()}", "--batch-size=10000", "--reporting-period=0"],
                       check=True, capture_output=True)
        s.flush()
    pair.both(load)
    metrics = json.loads(pair.servers[0].request("/api/v1/label/__name__/values", {"start": payloads.T // 1000})[2])["data"]
    for m in metrics:
        pair.compare("tsbs export", m, "/api/v1/export", {"match[]": m, "start": 0, "end": 4000000000}, unordered=True)
    files = sorted(f[2:-4] for f in os.listdir(a.dataset) if f.startswith("q-") and f.endswith(".dat"))
    for q in files:
        for method, path, body, content_type in capture_queries(a.tools, a.dataset, q)[:a.max_queries]:
            headers = {"Content-Type": content_type} if content_type else {}
            pair.compare("tsbs queries", f"{q}: {method} {path}", path, None, body, method, headers)


def run_protocols(pair):
    export = {"match[]": '{__name__!~"cpu_usage_.*"}', "start": 0, "end": 4000000000}
    native = None
    for name, path, body, headers in payloads.ingestion():
        pair.compare("ingestion", name, path, None, body, "POST", headers)
    for name, listener, net, data in payloads.line_protocols():
        pair.both(lambda s: s.send_raw(listener, net, data))
    time.sleep(1)  # UDP packets have no acknowledgement
    pair.both(Server.flush)
    pair.compare("protocols", "export after all protocols", "/api/v1/export", export, unordered=True)
    # Every server imports the native exports of both.
    for i, src in enumerate(pair.servers):
        _, _, native = src.request("/api/v1/export/native", {**export, "match[]": '{__name__=~"rw_.*|vmj.*|in1.*"}'})
        pair.compare("ingestion", f"native export of {src.name}", f"/api/v1/import/native?extra_label=from={i}", None, native, "POST")
    pair.both(Server.flush)
    pair.compare("protocols", "export after the native import", "/api/v1/export", export, unordered=True)
    metrics = lambda s: (200, {}, b"\n".join(sorted(
        l for l in s.request("/metrics")[2].splitlines()
        if re.match(rb"vm_rows_inserted_total|vm_rows_invalid_total|vm_protoparser_rows_read_total|vm_http_request_errors_total"
                    rb"|vm_ingestserver_|vm_rows_added_to_storage_total", l))))
    pair.report.check("protocols", "ingestion metrics", *pair.both(metrics))


def run_requests(pair):
    unordered = ("/api/v1/export", "/federate", "/prometheus/api/v1/export")
    for path, args in payloads.requests():
        if path == "/api/v1/export/native" and "match[]" in args and args["match[]"] != "{":
            continue  # binary; its content is compared by run_protocols
        pair.compare("requests", f"GET {path} {args}", path, args, unordered=path.startswith(unordered))
    for path, args in payloads.requests()[:120]:
        pair.compare("requests", f"POST {path} {args}", path, None, urlencode(args, doseq=True).encode(), "POST",
                     {"Content-Type": "application/x-www-form-urlencoded"}, unordered=path.startswith(unordered))
    for path, args in payloads.MUTATIONS:
        pair.compare("requests", f"POST {path} {args}", path, args, method="POST")
    for q in ("count({hostname='host_5'})", "count({__name__!=''})"):
        pair.compare("requests", f"after deletion: {q}", "/api/v1/query", {"query": q, "time": payloads.T // 1000 + 40000})


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--go", default=f"{HOME}/release/victoria-metrics-prod")
    p.add_argument("--rust", required=True)
    p.add_argument("--dataset", default=f"{HOME}/data/cpu-100-1d")
    p.add_argument("--tools", default=f"{HOME}/bin")
    p.add_argument("--work", help="parent of the temporary directory (default: the system one)")
    p.add_argument("--max-queries", type=int, default=1000, help="per TSBS query type")
    p.add_argument("--skip-tsbs", action="store_true")
    p.add_argument("--keep", action="store_true", help="keep the data, logs and differing responses")
    a = p.parse_args()
    work = tempfile.mkdtemp(prefix="compare-", dir=a.work)
    report, servers = Report(work), []
    try:
        servers = [Server("go", a.go, work)]
        servers.append(Server("rust", a.rust, work))
        pair = Pair(*servers, report)
        if not a.skip_tsbs:
            run_tsbs(pair, a)
        run_protocols(pair)
        run_requests(pair)
    finally:
        codes = [s.stop() for s in servers]
    print("exit codes:", codes)
    result = report.finish() or int(any(codes))
    if a.keep or result:
        print(f"see {work}")
    else:
        shutil.rmtree(work)
    return result


if __name__ == "__main__":
    sys.exit(main())
