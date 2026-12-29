"""Ingestion payloads and requests which compare_responses.py sends to both servers.

All timestamps are pinned, since the exports would differ otherwise.
"""
import gzip, json, struct, zlib
from urllib.parse import quote, urlencode

T = 1767225600000  # 2026-01-01T00:00:00Z, the start of the TSBS data


# --- A minimal protobuf writer.

def varint(n):
    n &= (1 << 64) - 1
    out = bytearray()
    while n > 0x7F:
        out.append(n & 0x7F | 0x80)
        n >>= 7
    out.append(n)
    return bytes(out)


def f_varint(num, v):
    return varint(num << 3) + varint(v)


def f_double(num, v):
    return varint(num << 3 | 1) + struct.pack("<d", v)


def f_fixed64(num, v):
    return varint(num << 3 | 1) + struct.pack("<Q", v)


def f_bytes(num, v):
    v = v.encode() if isinstance(v, str) else v
    return varint(num << 3 | 2) + varint(len(v)) + v


def packed(num, items, fmt=None):
    return f_bytes(num, b"".join(struct.pack(fmt, i) if fmt else varint(i) for i in items))


def snappy(data):
    """Snappy block format with literals only."""
    out = bytearray(varint(len(data)))
    for i in range(0, len(data), 60):
        chunk = data[i:i + 60]
        out.append((len(chunk) - 1) << 2)
        out += chunk
    return bytes(out)


def remote_write():
    def series(labels, samples):
        body = b"".join(f_bytes(1, f_bytes(1, k) + f_bytes(2, v)) for k, v in labels)
        return f_bytes(1, body + b"".join(f_bytes(2, f_double(1, v) + f_varint(2, ts)) for v, ts in samples))

    meta = f_bytes(3, f_varint(1, 1) + f_bytes(2, "rw_series") + f_bytes(4, "some help") + f_bytes(5, "seconds"))
    nan, inf = float("nan"), float("inf")
    return (series([("__name__", "rw_series"), ("a", "b")], [(1.5, T), (-2, T + 1000), (nan, T + 2000)])
            + series([("__name__", "rw_series2"), ("z", "\u044f \" \\ \n"), ("empty", "")], [(inf, T), (-inf, T + 5)])
            + series([("job", "no name")], [(3, T)]) + meta)


def otlp():
    ns = T * 1000000
    attr = lambda k, v: f_bytes(1, k) + f_bytes(2, f_bytes(1, v))
    # NumberDataPoint: attributes=7, time=3, as_double=4, as_int=6 (sfixed64)
    point = lambda v, *a: b"".join(f_bytes(7, x) for x in a) + f_fixed64(3, ns) + f_double(4, v)
    gauge = f_bytes(1, "otlp.gauge") + f_bytes(2, "desc") + f_bytes(3, "By") + f_bytes(
        5, f_bytes(1, point(1.25, attr("k", "v"))) + f_bytes(1, point(2)))
    total = f_bytes(1, "otlp_sum") + f_bytes(
        7, f_bytes(1, point(10, attr("k.x", "v"))) + f_varint(2, 2) + f_varint(3, 1))
    # HistogramDataPoint: attributes=9, time=3, count=4, sum=5, bucket_counts=6, explicit_bounds=7
    hist_point = (f_bytes(9, attr("h", "1")) + f_fixed64(3, ns) + f_fixed64(4, 6) + f_double(5, 12.5)
                  + packed(6, [1, 2, 3], "<Q") + packed(7, [0.5, 5], "<d"))
    hist = f_bytes(1, "otlp_hist") + f_bytes(9, f_bytes(1, hist_point) + f_varint(2, 2))
    # ExponentialHistogramDataPoint: scale=6 (sint32), zero_count=7, positive=8{offset=1, counts=2}
    exp_point = (f_fixed64(3, ns) + f_fixed64(4, 7) + f_double(5, 20) + f_varint(6, 2) + f_fixed64(7, 1)
                 + f_bytes(8, f_varint(1, 4) + packed(2, [1, 2, 3])))
    exp = f_bytes(1, "otlp_exp") + f_bytes(10, f_bytes(1, exp_point) + f_varint(2, 2))
    # SummaryDataPoint: time=3, count=4, sum=5, quantile_values=6
    quantiles = b"".join(f_bytes(6, f_double(1, q) + f_double(2, v)) for q, v in ((0.5, 1), (0.99, 9)))
    summary = f_bytes(1, "otlp_summary") + f_bytes(
        11, f_bytes(1, f_fixed64(3, ns) + f_fixed64(4, 3) + f_double(5, 11) + quantiles))
    metrics = b"".join(f_bytes(2, m) for m in (gauge, total, hist, exp, summary))
    scope = f_bytes(1, f_bytes(1, "scope") + f_bytes(2, "v1"))
    resource = f_bytes(1, f_bytes(1, attr("service.name", "svc")) + f_bytes(1, attr("job", "j")))
    return f_bytes(1, resource + f_bytes(2, scope + metrics))


def datadog_sketch():
    sec = T // 1000
    # Dogsketch: ts=1, cnt=2, min=3, max=4, avg=5, sum=6, k=7 (packed sint32), n=8 (packed uint32)
    dog = (f_varint(1, sec) + f_varint(2, 6) + f_double(3, 1) + f_double(4, 9) + f_double(5, 4) + f_double(6, 24)
           + packed(7, [2 * 1338, 2 * 1400, 2 * 1500]) + packed(8, [1, 2, 3]))
    return f_bytes(1, f_bytes(1, "dd.sketch") + f_bytes(2, "host1") + f_bytes(4, "env:prod") + f_bytes(7, dog))


def datadog_v2():
    point = f_double(1, 0.25) + f_varint(2, T // 1000)
    series = (f_bytes(1, f_bytes(1, "host") + f_bytes(2, "h3")) + f_bytes(2, "dd.v2pb") + f_bytes(3, "env:test")
              + f_bytes(3, "host:other") + f_bytes(4, point) + f_varint(5, 3) + f_bytes(7, "kube"))
    return f_bytes(1, series)


# A series with updates, which are applied with `merge_latest_label=rev`. The revisions are numbers, one of an update without a series.
UPDATES = "".join(
    f'upd{{job="{job}"{labels}}} {value} {T + minute * 60000}\n'
    for job, labels, value, minutes in (
        ("a", "", 0, range(600, 660)), ("a", ',rev="10"', 10, (612, 613)), ("a", ',rev="9"', 9, (610, 611, 612, 620)),
        ("a", ',rev="-1"', -1, (605, 612)), ("a", ',rev="11"', 11, (662,)), ("b", "", 5, range(600, 660)), ("c", ',rev="1"', 3, (610, 611)),
        ("bad", ',rev="1.5"', 1, (610,)))
    for minute in minutes).encode()


def ingestion():
    """(name, path, body, headers) of the HTTP protocols."""
    s, j = T // 1000, {"Content-Type": "application/json"}
    influx = (f"in1,host=a,dc=\\ x\\,y f1=1,f2=2i,f3=t,f4=\"str\" {T}000000\n# comment\n"
              f"in1,host=b f1=-1.5e3 {T}000000\nin2 value=7u {T}000000\nbad line\nin3,a= v=3 {T}000000\n").encode()
    prom = ("# HELP prom_a help \\n text\n# TYPE prom_a counter\n"
            f"prom_a{{x=\"1\",y=\"a\\\"b\\\\c\\n\"}} 5 {T}\nprom_a 6.25e-3 {T + 1}\nprom_nan NaN {T}\nprom_inf -Inf {T}\n"
            f"broken{{ 1\n{{\"quoted.name\",b=\"c\"}} 4 {T}\nex 1 {T} # {{trace_id=\"1\"}} 2 3\n").encode()
    csv = f"GOOG,1.23,4.56,NYSE,{s}\nMSFT,23,56,NASDAQ,{s}\nbad,line\n,1,2,3,{s}\n".encode()
    vmjson = "\n".join([
        json.dumps({"metric": {"__name__": "vmj", "a": "b"}, "values": [1, 2.5, None], "timestamps": [T, T + 10, T + 20]}),
        '{"metric":{"__name__":"vmj_inf"},"values":["Infinity","-Infinity"],"timestamps":[%d,%d]}' % (T, T + 1),
        '{"metric":{},"values":[1],"timestamps":[1]}', '{"metric":{"__name__":"mismatch"},"values":[1,2],"timestamps":[1]}',
    ]).encode()
    dd1 = json.dumps({"series": [{"metric": "dd.v1-x", "points": [[s, 0.5], [s + 1, 1]], "host": "h", "device": "d",
                                  "tags": ["env:test", "notag", "a.b:c:d"], "type": "rate", "interval": 20}]}).encode()
    dd2 = json.dumps({"series": [{"metric": "dd.v2", "type": 0, "points": [{"timestamp": s, "value": 0.7}],
                                  "resources": [{"name": "h2", "type": "host"}], "source_type_name": "kube",
                                  "tags": ["env:test"]}]}).encode()
    newrelic = json.dumps([{"EntityID": 28257883748326179, "IsAgent": True, "Events": [
        {"eventType": "SystemSample", "timestamp": s, "entityKey": "macbook", "dc": "1", "diskWritesPerSecond": 0.1,
         "uptime": 762376}]}]).encode()
    zabbix = "\n".join(json.dumps(x) for x in [
        {"host": {"host": "h1", "name": "n1"}, "item_tags": [], "itemid": 1, "name": "zbx a", "clock": s, "ns": 7000000,
         "value": 10, "type": 0},
        {"host": {"host": "h2", "name": "n2"}, "item_tags": [{"tag": "foo 2", "value": "v"}], "groups": ["g1", "g2"],
         "itemid": 2, "name": "zbx_b", "clock": s, "ns": 0, "value": 20, "type": 3}]).encode()
    otsdb = json.dumps([{"metric": "otsdb.http", "value": 45.34, "timestamp": s, "tags": {"a b": "c"}},
                        {"metric": "otsdb.str", "value": "43", "timestamp": str(s)}]).encode()
    fmt = quote("2:metric:csv_a,3:metric:csv_b,1:label:ticker,4:label:market,5:time:unix_s")
    rw = remote_write()
    out = [
        ("influx", "/write?db=mydb&extra_label=e=1", influx, {}),
        ("influx gzip v2", "/influx/api/v2/write?precision=s", gzip.compress(f"inz,a=b v=1 {s}\n".encode()),
         {"Content-Encoding": "gzip"}),
        ("influx stream", "/write?precision=ms", f"ins,a=b v=1,w=2 {T}\n".encode() * 3, {"Stream-Mode": "1"}),
        ("prometheus text", "/api/v1/import/prometheus?extra_label=e=1", prom, {}),
        ("prometheus default timestamp", f"/api/v1/import/prometheus?timestamp={T}", b"promts 1\npromts2{a=\"b\"} 2\n", {}),
        ("pushgateway", f"/api/v1/import/prometheus/metrics/job/myjob/instance@base64/aG9zdA?timestamp={T}",
         b"push_a 1\npush_b{c=\"d\"} 2\n", {}),
        ("csv", f"/api/v1/import/csv?format={fmt}&extra_label=e=1", csv, {}),
        ("json lines", "/api/v1/import", vmjson, {}),
        ("remote write", "/api/v1/write", snappy(rw), {"Content-Encoding": "snappy"}),
        ("opentelemetry", "/opentelemetry/v1/metrics", otlp(), {"Content-Type": "application/x-protobuf"}),
        ("datadog v1", "/datadog/api/v1/series", dd1, j),
        ("datadog v1 deflate", "/datadog/api/v1/series", zlib.compress(dd1.replace(b"v1-x", b"v1z")),
         {**j, "Content-Encoding": "deflate"}),
        ("datadog v2", "/datadog/api/v2/series", dd2, j),
        ("datadog v2 protobuf", "/datadog/api/v2/series", datadog_v2(), {"Content-Type": "application/x-protobuf"}),
        ("datadog sketches", "/datadog/api/beta/sketches", datadog_sketch(), {"Content-Type": "application/x-protobuf"}),
        ("newrelic", "/newrelic/infra/v2/metrics/events/bulk", newrelic, j),
        ("zabbixconnector", "/zabbixconnector/api/v1/history", zabbix, j),
        ("opentsdb http", "opentsdbhttp:/api/put?extra_label=e=1", otsdb, j),
        ("opentsdb http on the telnet port", "opentsdb:/api/put", otsdb.replace(b"otsdb", b"otsdb2"), j),
        ("graphite tags", "/tags/tagSeries", urlencode({"path": "tagged;a=b;c=d"}).encode(),
         {"Content-Type": "application/x-www-form-urlencoded"}),
    ]
    try:
        from compression import zstd
        out.append(("remote write zstd", "/api/v1/write", zstd.compress(rw.replace(b"rw_series", b"rz_series")),
                    {"Content-Encoding": "zstd"}))
    except ImportError:
        pass
    # Errors.
    for name, path, headers in [
        ("remote write", "/api/v1/write", {"Content-Encoding": "snappy"}), ("json", "/api/v1/import", {}),
        ("csv", "/api/v1/import/csv?format=1:foo:bar", {}), ("csv without format", "/api/v1/import/csv", {}),
        ("native", "/api/v1/import/native", {}), ("otlp", "/opentelemetry/v1/metrics", {}),
        ("otlp json", "/opentelemetry/v1/metrics", j), ("datadog", "/datadog/api/v1/series", j),
        ("datadog v2", "/datadog/api/v2/series", j), ("newrelic", "/newrelic/infra/v2/metrics/events/bulk", j),
        ("zabbix", "/zabbixconnector/api/v1/history", j), ("influx", "/write", {}),
        ("prometheus", "/api/v1/import/prometheus", {}), ("extra label", "/write?extra_label=foo", {}),
        ("timestamp", "/api/v1/import/prometheus?timestamp=zz", {}), ("precision", "/write?precision=q", {}),
        ("encoding", "/write", {"Content-Encoding": "foobar"}), ("gzip", "/write", {"Content-Encoding": "gzip"}),
        ("opentsdb", "opentsdbhttp:/api/put", j), ("opentsdb path", "opentsdbhttp:/foo", j),
    ]:
        out.append((f"garbage: {name}", path, b"{garbage", headers))
    out.append(("series updates", "/api/v1/import/prometheus", UPDATES, {}))
    return out


def line_protocols():
    """(name, listener, net, data) of the protocols which aren't HTTP."""
    s = T // 1000
    out = []
    for net in ("tcp", "udp"):
        out += [
            (f"graphite {net}", "graphite", net, f"gr.{net}.foo;t=v 1.5 {s}\ngr.{net}.bar 2 {s}\nbad\n".encode()),
            (f"influx {net}", "influx", net, f"ilp_{net},a=b v=1,w=2 {T}000000\n".encode()),
            (f"opentsdb {net}", "opentsdb", net, f"put ts.{net} {s} 42 host=web01 dc=x\nput ts.{net}.ms {T} 1 a=b\n".encode()),
        ]
    return out


def requests(start=T // 1000, end=T // 1000 + 86400):
    """GET requests as (path, args); a list in args repeats the argument."""
    rng = {"start": start, "end": end}
    hour = {"start": start + 36000, "end": start + 39600}
    out = []
    queries = [
        "cpu_usage_user{hostname='host_1'}", "sum(cpu_usage_user) by (region)", "avg(cpu_usage_user)", "count(up) or vector(0)",
        "topk(3, avg_over_time(cpu_usage_user[1h]))", "rate(cpu_usage_user{hostname=~'host_[12]'}[5m])", "1+2*3^2", "time()",
        "histogram_quantile(0.9, sum(rate(otlp_hist_bucket[1h])) by (le))", "absent(nosuchmetric)", "nosuchmetric",
        "label_replace(cpu_usage_idle{hostname='host_3'}, 'x', '$1', 'region', '(.*)-.*')", "cpu_usage_user > 99.5",
        "{__name__=~'cpu_usage_(user|system)', hostname='host_7'}", "quantile(0.5, cpu_usage_nice) by (os)",
        "WITH (f(x) = x*2) f(cpu_usage_user{hostname='host_1'})", "count_values('v', cpu_usage_user)", "scalar(sum(cpu_usage_user))",
        "'foo'", "cpu_usage_user{hostname='host_1'} offset 1h", "cpu_usage_user{hostname='host_1'} @ end()",
        "sum(cpu_usage_user) / count(cpu_usage_user) - avg(cpu_usage_user)", "round(stddev(cpu_usage_user) by (team), 1e-6)",
        "aggr_over_time(('min_over_time','max_over_time'), cpu_usage_user{hostname='host_1'}[1h])", "sort_desc(sum(max_over_time(cpu_usage_user[1h])) by (region))",
        "predict_linear(cpu_usage_user{hostname='host_1'}[1h], 3600)", "sum(sum_over_time(cpu_usage_user[1h:5m])) by (region)",
        "limitk(2, cpu_usage_user)", "outliersk(2, avg_over_time(cpu_usage_user[1h]))", "{hostname='host_1'}", "rw_series2", "vmj", "prom_a",
        # Errors.
        "sum(", "foo{", "rate(foo)", "nosuchfunc(x)", "", "foo[5m", "{a=~'('}", "sum(x) by", "1 +", "label_replace(foo)",
    ]
    for q in queries:
        out.append(("/api/v1/query", {"query": q, "time": start + 40000}))
        out.append(("/api/v1/query_range", {"query": q, **hour, "step": "5m"}))
    out += [("/api/v1/query", {"query": "cpu_usage_user{hostname='host_1'}[1m]", "time": start + 40000}),
            ("/api/v1/query", {"query": "cpu_usage_user{hostname='host_1'}[10m:1m]", "time": start + 40000}),
            ("/prometheus/api/v1/query", {"query": "cpu_usage_user{hostname='host_1'}", "time": start + 40000}),
            ("/api/v1/query", {"query": "cpu_usage_user{hostname='host_1'}", "time": "zz"}),
            ("/api/v1/query_range", {"query": "vector(1)", "start": "2026-01-01T01:00:00Z", "end": "2026-01-01T02:00:00Z", "step": 60}),
            ("/api/v1/query_range", {"query": "up", **hour, "step": "0"}),
            ("/api/v1/query_range", {"query": "up", **hour, "step": "foo"}),
            ("/api/v1/query_range", {"query": "sum(cpu_usage_user)", **rng, "step": "1ms"}),
            ("/api/v1/query", {"query": "sum(cpu_usage_user)", "time": start + 40000, "extra_label": "region=eu-west-1"}),
            ("/api/v1/query", {"query": "sum(cpu_usage_user)", "time": start + 40000, "extra_filters[]": "{region=~'eu.*'}"})]
    # The results with and without the updates have separate entries in the cache.
    for merge in ({"merge_latest_label": "rev"}, {}, {"merge_latest_label": "rev"}, {"merge_latest_label": "nosuch"}):
        for q in ("upd{job!='bad'}", "sum_over_time(upd{job!='bad'}[15m])", "sum(count_over_time(upd{job!='bad'}[20m])) by (job, rev)", "upd"):
            out += [("/api/v1/query", {"query": q, "time": start + 39600, **merge}),
                    ("/api/v1/query_range", {"query": q, "start": start + 36000, "end": start + 39900, "step": 60, **merge})]
        out += [("/api/v1/query", {"query": f"upd{{job='a'}}[{w}]", "time": start + 39600, **merge}) for w in ("1h", "1h:1m")]
    host1 = {"match[]": "{hostname='host_1'}"}
    for path in ("/api/v1/labels", "/api/v1/label/hostname/values", "/api/v1/label/__name__/values", "/api/v1/label/nosuch/values",
                 "/api/v1/series", "/prometheus/api/v1/labels"):
        for args in ({}, rng, {**rng, **host1}, {**rng, "match[]": ["prom_a", "vmj"]}, {**rng, "match[]": "{"}, {"start": "x"},
                     {**rng, **host1, "limit": 100000}, {**rng, "limit": "z"}):
            out.append((path, args))
    for path in ("/api/v1/export", "/api/v1/export/csv", "/api/v1/export/native", "/federate"):
        out += [(path, {}), (path, {"match[]": "{"}), (path, {"match[]": "nosuch", **rng}), (path, {**host1, "start": "zz"})]
    out += [("/api/v1/export", {**host1, **hour, "format": f}) for f in ("prometheus", "promapi", "foo")]
    out += [("/api/v1/export", {**host1, **hour, "max_rows_per_line": 100}), ("/api/v1/export", {**host1, **hour, "reduce_mem_usage": 1}),
            ("/api/v1/export/csv", {**host1, **hour, "format": "__name__,hostname,__value__,__timestamp__:rfc3339"}),
            ("/api/v1/export/csv", {**host1, **hour, "format": "__value__,__timestamp__:unix_s"}),
            ("/federate", {**host1, "start": start + 86000, "end": start + 86390}), ("/federate", {"match[]": "rw_series2", **rng})]
    day = {"date": "2026-01-01"}
    out += [("/api/v1/status/tsdb", a) for a in (day, {**day, "topN": 3}, {**day, "match[]": "cpu_usage_user"}, {"date": "zz"},
                                                 {**day, "focusLabel": "hostname"}, {**day, "topN": "x"}, {"date": "2020-01-01"})]
    out += [("/metrics/find", {"query": q}) for q in ("*", "gr.*", "gr.tcp.*", "gr.tcp.{foo,bar}", "", "nosuch.*")]
    out += [("/metrics/find", {"query": "gr.*", "format": f}) for f in ("completer", "treejson", "zz")]
    out += [("/metrics/find", {"query": "gr.*", "wildcards": 1}), ("/metrics/expand", {"query": ["gr.*", "ts.*"]}),
            ("/metrics/expand", {"query": "gr.*", "leavesOnly": 1, "groupByExpr": 1}), ("/metrics/index.json", {}),
            ("/graphite/metrics/index.json", {"jsonp": "cb"}), ("/tags", {}), ("/tags", {"filter": "host", "limit": 5}), ("/tags/a", {}),
            ("/tags/hostname", {"filter": "host_1"}), ("/tags/findSeries", {"expr": ["name=tagged", "a=b"]}), ("/tags/findSeries", {}),
            ("/tags/findSeries", {"expr": "foo"}), ("/tags/autoComplete/tags", {"tagPrefix": "h"}), ("/tags/nosuch", {}),
            ("/tags/autoComplete/values", {"tag": "a", "valuePrefix": "b"}), ("/tags/autoComplete/values", {}),
            ("/functions", {}), ("/functions", {"grouped": 1}), ("/functions/sumSeries", {}), ("/functions/zz", {})]
    render = {"from": start - 60, "until": start + 120, "format": "json"}
    targets = ["gr.tcp.foo", "gr.*.bar", "sumSeries(gr.*.*)", "aliasByNode(gr.tcp.*, 1, 2)", "seriesByTag('name=tagged')", "nosuch",
               "movingAverage(gr.tcp.bar, 2)", "scale(gr.tcp.bar,10)", "constantLine(5)", "zz(", "nosuchFn(gr.tcp.foo)",
               "seriesByTag('hostname=host_1', 'name=cpu_usage_user')", "sortByName(gr.*.*)", "alias(gr.tcp.bar,'x')"]
    out += [("/render", {**render, "target": t}) for t in targets]
    out += [("/render", {**render, "target": "gr.tcp.bar", "format": "raw"}), ("/render", {}), ("/render", {**render, "from": "zz", "target": "a"}),
            ("/render", {**render, "target": ["gr.tcp.bar", "gr.udp.bar"], "maxDataPoints": 2, "jsonp": "cb"})]
    out += [(p, {}) for p in (
        "/", "/api/v1/status/buildinfo", "/api/v1/rules", "/api/v1/alerts", "/api/v1/notifiers", "/api/v1/query_exemplars", "/api/v1/metadata",
        "/api/v1/status/active_queries", "/health", "/ready", "/-/healthy", "/-/ready", "/ping", "/robots.txt", "/nosuch", "/api/v1/nosuch",
        "/vmui", "/vmui/", "/vmui/config.json", "/vmui/timezone", "/graph", "/graph/", "/vmalert", "/vmalert/", "/api/v1/series/count",
        "/expand-with-exprs", "/prettify-query", "/snapshot/list", "/snapshot/delete", "/influx/query", "/influx/health", "/influx/ping",
        "/datadog/api/v1/validate", "/newrelic", "/newrelic/inventory/deltas", "/api/v1/status/metric_names_stats", "/favicon.ico",
        "/api/v1/admin/tsdb/delete_series", "/tags/delSeries", "/internal/force_merge", "/internal/resetRollupResultCache", "/static/css/x.css",
        "/internal/force_flush", "/config", "/api/v1/status/config", "/-/reload", "/prometheus/graph", "/prometheus", "/snapshot/create",
        "/datadog/api/v1/check_run", "/datadog/intake", "/datadog/api/v1/metadata", "/datadog/zz", "/zabbixconnector/api/v1/history")]
    out += [("/prettify-query", {"query": "sum( foo{a='b'} )by(x)"}), ("/prettify-query", {"query": "sum("}),
            ("/expand-with-exprs", {"expr": "WITH (x = 5) x+y"}), ("/expand-with-exprs", {"expr": "WITH (x = 5) x+y", "format": "json"}),
            ("/api/v1/metadata", {"metric": "rw_series"}), ("/api/v1/metadata", {"limit": 1}), ("/api/v1/metadata", {"limit": "x"}),
            ("/snapshot/delete", {"snapshot": "nosuch"}), ("/api/v1/status/metric_names_stats", {"limit": 5, "match_pattern": "cpu_usage_i"}),
            ("/metric-relabel-debug", {"metric": "{a=\"b\"}", "relabel_configs": "- action: labeldrop\n  regex: a", "format": "json"})]
    # Go's parser limits regexps. The last two are valid.
    for re in ("(" * 1001 + "b" + ")" * 1001, "(?:" + "a" * 3400 + "){1000}", "b{1001}", "b**", "(" * 300 + "host_1" + ")" * 300,
               "(?:x|" * 1001 + "host_1" + ")" * 1001):
        for op in ("=~", "!~"):
            selector = f'cpu_usage_user{{hostname{op}"{re}"}}'
            out += [("/api/v1/query", {"query": f"count({selector})", "time": start + 40000}),
                    ("/api/v1/series", {**rng, "match[]": selector}), ("/api/v1/export", {**hour, "match[]": selector}),
                    ("/api/v1/labels", {**rng, "match[]": "cpu_usage_user", "extra_filters[]": f'{{hostname{op}"{re}"}}'}),
                    ("/tags/findSeries", {"expr": f"hostname{op}{re}"}),
                    ("/tags/autoComplete/values", {"expr": f"hostname{op}{re}", "tag": "region"})]
        out += [("/api/v1/query", {"query": f"label_replace(prom_a, 'x', '$1', 'a', '{re}')", "time": start + 40000}),
                ("/render", {**render, "target": f"grep(gr.tcp.*, '{re}')"}), ("/tags/hostname", {"filter": re}),
                ("/api/v1/status/metric_names_stats", {"match_pattern": re})]
    return out


# Last, since they change the data: (path, args) sent as POST.
MUTATIONS = [("/api/v1/admin/tsdb/delete_series", {"match[]": "{hostname='host_5'}"}), ("/api/v1/admin/tsdb/delete_series", {"match[]": "{"}),
             ("/api/v1/admin/tsdb/delete_series", {}), ("/tags/delSeries", {"path": "tagged;a=b;c=d"}),
             ("/internal/resetRollupResultCache", {}), ("/api/v1/admin/status/metric_names_stats/reset", {}),
             ("/snapshot/delete_all", {}), ("/internal/force_merge", {}), ("/-/reload", {})]
