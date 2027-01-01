<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
    <img src="assets/logo.svg" alt="EsMetrics" width="420">
  </picture>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue" alt="License"></a>
  <a href="https://github.com/softalink/esmetrics/actions/workflows/ci.yml"><img src="https://github.com/softalink/esmetrics/actions/workflows/ci.yml/badge.svg?branch=master" alt="CI"></a>
  <a href="https://github.com/softalink/esmetrics/actions/workflows/codeql.yml"><img src="https://github.com/softalink/esmetrics/actions/workflows/codeql.yml/badge.svg?branch=master" alt="CodeQL"></a>
  <a href="https://sonarcloud.io/summary/overall?id=softalink_esmetrics"><img src="https://sonarcloud.io/api/project_badges/measure?project=softalink_esmetrics&metric=alert_status" alt="SonarQube quality gate"></a>
  <a href="https://sonarcloud.io/summary/overall?id=softalink_esmetrics"><img src="https://sonarcloud.io/api/project_badges/measure?project=softalink_esmetrics&metric=vulnerabilities" alt="SonarQube vulnerabilities"></a>
  <a href="https://sonarcloud.io/summary/overall?id=softalink_esmetrics"><img src="https://sonarcloud.io/api/project_badges/measure?project=softalink_esmetrics&metric=bugs" alt="SonarQube bugs"></a>
  <img src="https://img.shields.io/badge/platforms-Linux%20%7C%20Windows-informational" alt="Platforms">
</p>

**EsMetrics** is a fast time series database by [Softalink LLC](https://softalink.com): an unofficial port of
[VictoriaMetrics](https://github.com/VictoriaMetrics/VictoriaMetrics) to Rust. It covers the single-node server, the
cluster version and the tools, with the same flags, HTTP API, ingestion protocols, scraping, web interface and on-disk format. The file
[UPSTREAM](UPSTREAM) names the ported version.

- ⚡ **Less CPU, memory and storage** than the official Go binaries in the [TSBS](https://github.com/timescale/TSBS) `cpu-only` benchmark, on Linux
  and on Windows: 58-83% less CPU for loading and queries on a single node. This workload favours the port; with other data, loading takes about 30-45% less CPU, and the
  storage size is about the same, see [Benchmarks](#benchmarks)
- 🔁 **Drop-in compatible**: flags, HTTP APIs, metrics and configs have the official names, so existing agents, Grafana dashboards, configs and queries keep
  working, except for the [differences](#differences-from-go). Only the programs have [their own names](#coming-from-victoriametrics)
- 💾 **The same data**: Go and Rust open each other's data directories and restore each other's backups
- 🧩 **Cluster version included**: official and ported nodes can be mixed in one cluster
- 🪟 **Native Windows build**, tested and benchmarked on a real Windows host
- 🔄 **Follows upstream**: `master` is the port of upstream's `master`, and tags are ports of its tags

> **⚠️ Not ready for production use.** No human has reviewed the code, and crashes caused by hostile input weren't reviewed. See
> [Security](#security) and the log of the work in [docs/STATUS.md](docs/STATUS.md).

EsMetrics isn't affiliated with or endorsed by the VictoriaMetrics authors.

## Quick start

[Build the programs from source](#building-from-source), or unpack a [release](https://github.com/softalink/esmetrics/releases) and put its
directory in `PATH` instead. Then start the server. It keeps the data for a year here:

```bash
export PATH="$PWD/target/release:$PATH"     # in each terminal, also for the examples below
esmetrics -storageDataPath=victoria-metrics-data -retentionPeriod=1y
```

Then, in another terminal:

```bash
# Ingest with the Influx line protocol
curl -X POST 'http://localhost:8428/write' \
  --data-binary 'cpu,host=web01 usage_user=42.5,usage_system=7.1'

# Query with the Prometheus HTTP API. New samples are visible after 30 seconds, see -search.latencyOffset
curl 'http://localhost:8428/api/v1/query' --data-urlencode 'query=cpu_usage_user{host="web01"}'
```

The examples are for a Unix shell; see [Windows](#windows) for the differences there. The web interface is at <http://localhost:8428/esmui/>. Run a program with `-help` for all its flags. The
[VictoriaMetrics docs](https://docs.victoriametrics.com/victoriametrics/) apply, except for the [differences from Go](#differences-from-go).

## Programs

| Program | Purpose |
|---|---|
| `esmetrics` | the single-node server |
| `esstorage`, `esinsert`, `esselect` | the cluster version: storing the data, distributing the ingested data among the storage nodes, and querying them |
| `esmagent` | collects metrics by scraping and all the push protocols, relabels, aggregates, and sends them to remote storages |
| `esmauth` | an HTTP proxy which authorizes, routes and balances requests |
| `esmalert` | evaluates alerting and recording rules |
| `esmalert-tool` | unit tests for these rules |
| `esmctl` | migrates data from OpenTSDB, InfluxDB, Prometheus, Thanos, Mimir, remote read and VictoriaMetrics |
| `esbackup`, `esrestore` | backups of snapshots to a directory, S3, GCS or Azure Blob Storage, and restoring them |

They have the flags of the official programs. Official and ported programs can be mixed in a cluster.

### Coming from VictoriaMetrics

| VictoriaMetrics | EsMetrics |
|---|---|
| `victoria-metrics` | `esmetrics` |
| `vmagent` | `esmagent` |
| `vmalert` | `esmalert` |
| `vmalert-tool` | `esmalert-tool` |
| `vmauth` | `esmauth` |
| `vmctl` | `esmctl` |
| `vmbackup` | `esbackup` |
| `vmrestore` | `esrestore` |
| `vmstorage` | `esstorage` |
| `vminsert` | `esinsert` |
| `vmselect` | `esselect` |
| vmui, at `/vmui/` | EsMetrics UI, at `/esmui/`; `/vmui/` still works |

The programs of earlier versions of this port have the names on the left, too. Replace the name in service files and scripts, and keep the rest: these have the
same names as in VictoriaMetrics, also where they contain one of the old names:

- all the flags with their default values, so `esmetrics` finds the data in `victoria-metrics-data` and `esstorage` in `vmstorage-data`, and environment variables;
- the metrics (`vm_*`, `vmagent_*`, ...) and their labels. `vm_app_version` still has `version="victoria-metrics-..."`, by which the official dashboards and alerts
  select the programs, while `-version` prints the new name;
- HTTP APIs, protocols between the programs, config files, and all the files on disk, including backups and the state files of `esmctl`;
- the kinds of nodes in errors, traces and logs of connections in a cluster, such as "cannot fetch labels from vmstorage nodes", since the node can be an official program, too.

Check these, if you use them:

- Rules on log messages: those of the start and stop have the new names, such as "started EsMetrics in ...".
- Checks of the text of `/-/healthy` and `/-/ready`: it is "EsMetrics is Healthy." and "EsMetrics is Ready.". Checks of the status code, and `/health` with its "OK", work as before.
- vmauth configs with `/vmui/.*` in `src_paths`: add `/esmui/.*`, to which the index pages link.
- A load balancer over both official and ported `vmselect` nodes: send the paths of the web interface to nodes of one kind only, since their files differ. Queries can go to all of them.
- Clients which expect the realm of the basic authentication: it is "EsMetrics". Browsers may ask for the password again.

### Cluster

Start each program in its own terminal:

```bash
esstorage -storageDataPath=storage -retentionPeriod=1y     # listens on 8482, 8400 for esinsert and 8401 for esselect
esinsert -storageNode=localhost:8400                       # listens on 8480
esselect -storageNode=localhost:8401                       # listens on 8481
```

```bash
curl 'http://localhost:8480/insert/0/influx/write' --data-binary 'cpu,host=web01 usage_user=42.5'
curl 'http://localhost:8481/select/0/prometheus/api/v1/query?query=cpu_usage_user'
```

List several nodes as `-storageNode=host1:8400,host2:8400`. The `0` in the URLs is the tenant.

### esmagent

It scrapes targets and accepts pushed metrics, and sends everything to all the given storages, with an on-disk queue for each of them:

```yaml
# scrape.yml
scrape_configs:
  - job_name: victoria-metrics
    static_configs:
      - targets: ["localhost:8428"]
```

```bash
esmagent -promscrape.config=scrape.yml \
  -remoteWrite.url=http://localhost:8428/api/v1/write \
  -remoteWrite.url=http://backup-region:8428/api/v1/write
```

### esmauth

```yaml
# auth.yml: the first token gives full access to one server. The second one only allows queries, which are balanced
# over two servers with the same data, such as those which esmagent writes to above
users:
  - bearer_token: WRITE_TOKEN
    url_prefix: http://localhost:8428
  - bearer_token: READ_TOKEN
    url_map:
      - src_paths: ["/api/v1/query.*", "/api/v1/series", "/api/v1/label.*"]
        url_prefix:
          - http://localhost:8428
          - http://backup-region:8428
        load_balancing_policy: least_loaded   # or first_available
```

```bash
esmauth -auth.config=auth.yml
curl -H 'Authorization: Bearer READ_TOKEN' 'http://localhost:8427/api/v1/query?query=up'
```

### esmalert and esmalert-tool

```yaml
# alerts.yml
groups:
  - name: example
    interval: 30s
    rules:
      - alert: HighLoad
        expr: node_load1 > 4
        for: 2m
        labels:
          severity: warning
        annotations:
          summary: "{{ $labels.instance }} load is {{ $value }}"
      - record: job:up:avg
        expr: avg(up) by (job)
```

```bash
esmalert -rule=alerts.yml \
  -datasource.url=http://localhost:8428 \
  -remoteWrite.url=http://localhost:8428 \
  -remoteRead.url=http://localhost:8428 \
  -notifier.url=http://localhost:9093
```

`esmalert -rule=alerts.yml -dryRun` only validates the rules. `esmalert-tool` tests them without a server:

```yaml
# test.yml
rule_files:
  - alerts.yml
evaluation_interval: 1m
tests:
  - name: high load fires after 2 minutes
    interval: 1m
    input_series:
      - series: 'node_load1{instance="h1"}'
        values: '5 5 5 5 5'
    alert_rule_test:
      - eval_time: 2m
        groupname: example
        alertname: HighLoad
        exp_alerts:
          - exp_labels: { severity: warning, instance: h1 }
            exp_annotations: { summary: "h1 load is 5" }
```

```bash
esmalert-tool unittest --files=test.yml
```

### Backup and restore

`esbackup` creates a snapshot, copies it, and deletes it afterwards. The destination is `fs:///abs/dir`, `s3://bucket/dir`, `gs://bucket/dir` or
`azblob://container/dir`:

```bash
esbackup -storageDataPath=victoria-metrics-data \
  -snapshot.createURL=http://localhost:8428/snapshot/create \
  -dst=fs:///backups/victoria-metrics
```

Stop the server before restoring into its data directory. **Local files which aren't in the backup are deleted there.**

```bash
esrestore -src=fs:///backups/victoria-metrics -storageDataPath=victoria-metrics-data
```

A backup to an existing destination is incremental. See [Cloud storages](#cloud-storages) for what is supported there.

## Compatibility

This port can open the data directories of the Go version which it is a port of (see [UPSTREAM](UPSTREAM)), and that version can open directories written by this port. Make a backup first.
The same holds for the on-disk queues of esmagent and for backups: each side continues and restores those of the other.

## Benchmarks

TSBS `cpu-only` with 4000 hosts and 3 days of data (1.04 billion samples), against the official binaries. The values are medians of 3 alternating runs per
side, with the server limited to 2 physical cores of an Intel i7-7700 with 32 GB of RAM and an NVMe SSD. [bench/README.md](bench/README.md) names the measured version and defines the comparison, which was fixed before the first Rust numbers.

**This workload favours the port.** With other data, load CPU is about 0.55-0.7x of Go's, and the storage size is about the same; see
[other workloads](bench/README.md#other-workloads).

### Resource usage

The cluster is one vminsert, two vmstorage and one vmselect on one machine, and its numbers are sums over the four processes.

| Linux | Single-node: Go | Rust | Cluster: Go | Rust |
|---|---|---|---|---|
| CPU, load | 2087 s | **355 s** | 2526 s | **1438 s** |
| CPU, queries | 887 s | **374 s** | 1026 s | **465 s** |
| Peak RSS | 1149 MB | **888 MB** | 2920 MB | **1843 MB** |
| Storage, settled | 427 MB | **362 MB** | 454 MB | **359 MB** |
| Storage, merged | 378 MB | **312 MB** | 393 MB | **328 MB** |
| Ingestion, samples/s | 1.96 M | **11.5 M** | 1.64 M | **2.51 M** |

| Windows Server 2025 | Single-node: Go | Rust | Cluster: Go | Rust |
|---|---|---|---|---|
| CPU, load | 2093 s | **398 s** | 2829 s | **1640 s** |
| CPU, queries | 967 s | **407 s** | 1224 s | **522 s** |
| Peak working set | 1149 MB | **1045 MB** | 3114 MB | **2343 MB** |
| Peak private working set | 1098 MB | **725 MB** | 1945 MB | **1458 MB** |
| Peak commit | 1157 MB | **999 MB** | 2763 MB | **2474 MB** |
| Storage, settled | 438 MB | **350 MB** | 432 MB | **361 MB** |
| Storage, merged | 380 MB | **312 MB** | 389 MB | **328 MB** |
| Ingestion, samples/s | 1.96 M | **10.4 M** | 1.46 M | **2.42 M** |

### Query latency

Means in ms, Go → Rust:

| Query type | Linux, single-node | Linux, cluster | Windows, single-node | Windows, cluster |
|---|---|---|---|---|
| single-groupby-1-1-1 | 0.64 → 0.44 | 1.08 → 1.01 | 0.75 → 0.66 | 1.12 → 1.12 |
| single-groupby-1-1-12 | 0.84 → 0.59 | 1.33 → 1.09 | 0.81 → 0.51 | 1.16 → 0.77 |
| single-groupby-1-8-1 | 1.15 → 0.84 | 1.86 → 1.86 | 1.14 → 0.90 | 1.86 → 1.61 |
| single-groupby-5-1-1 | 1.05 → 0.72 | 1.70 → 1.43 | 1.04 → 0.63 | 1.59 → 1.14 |
| single-groupby-5-1-12 | 2.87 → 1.84 | 3.33 → 2.41 | 2.57 → 1.71 | 3.28 → 2.30 |
| single-groupby-5-8-1 | 3.52 → 1.95 | 4.49 → 3.08 | 3.77 → 2.03 | 5.16 → 3.05 |
| cpu-max-all-1 | 1.85 → 1.31 | 2.67 → 2.04 | 1.83 → 1.18 | 2.68 → 1.89 |
| cpu-max-all-8 | 9.53 → 4.99 | 11.76 → 6.41 | 10.08 → 4.92 | 13.80 → 6.78 |
| double-groupby-1 | 535 → 223 | 620 → 282 | 581 → 246 | 744 → 323 |
| double-groupby-5 | 2,697 → 1,126 | 3,107 → 1,389 | 2,936 → 1,232 | 3,706 → 1,584 |
| double-groupby-all | 5,436 → 2,269 | 6,229 → 2,777 | 5,915 → 2,483 | 7,436 → 3,129 |

In the cluster two are level: `single-groupby-1-8-1` on Linux, and `single-groupby-1-1-1` on Windows, where short stalls after the load raise the mean of whichever
program runs second.

### Correctness

- All 8300 responses to the TSBS queries equal Go's byte for byte with 1 day of data: for 100 hosts with the single-node server, and for 4000 hosts with the cluster.
- About 2700 Rust tests pass, most of them translated from Go. Every Go test of the ported programs has a port, with a few cases
  [left out](docs/DESIGN.md#partial-ports).
- Go's own integration tests pass with the Rust programs on Linux: 52 for the single-node server and 59 for the cluster.

## Why a Rust implementation?

VictoriaMetrics is already one of the fastest open source time series databases. EsMetrics keeps its data structures and file formats, and changes how the work is done:

- **No garbage collector.** It took about 20% of Go's CPU time while loading the benchmark data.
- **Labels are hashed once per line.** Go looks up the series for every field of an Influx line; the port does it once for the labels which the fields share.
- **Smaller pending rows.** They refer to their series by a number and are grouped with a counting sort instead of comparing entire rows.
- **Compression chosen per block.** Where searching for repetitions doesn't pay off, values are only entropy-coded. This is smaller and faster for the
  benchmark data, and Go can read it.

[docs/DESIGN.md](docs/DESIGN.md) has the measurements and the design.

## Building from source

Linux and Windows on x86-64 are tested. A recent Rust toolchain is needed (1.101 is used for development, others weren't tried), and on Linux a C
compiler and `make`; for Windows see [below](#windows).

```bash
git clone https://github.com/softalink/esmetrics
cd esmetrics
cargo build --release --locked          # all the programs, in target/release
cargo test --workspace
```

The [releases](https://github.com/softalink/esmetrics/releases) page has prebuilt programs for each release published there. `master` must be built from source.

### Windows

All the programs build natively with the MSVC toolchain, and need neither WSL nor the Visual C++ redistributable: `cargo build --release --locked` in a shell
where the C++ build tools of Visual Studio are installed. Only Windows Server 2025 with NTFS was tested. Deleting a snapshot
needs a system which can delete links to files in use; this one can, older versions weren't tried. On Windows:

- **Stopping:** Ctrl+C, Ctrl+Break and closing the console stop a program gracefully, `taskkill /f` doesn't. The programs aren't Windows services themselves, as those of Go.
- **Reloading:** there is no SIGHUP, so configs are reloaded with `/-/reload` and the `*CheckInterval` flags.
- **Snapshots:** creating them, and so `esbackup`, needs the right to create symlinks, which administrators and users in the developer mode have. Without it the request fails; Go panics.
- **Heap profiles** aren't available, since the allocator is mimalloc there. `/debug/pprof/heap` returns an error.
- **Time zones:** `-loggerTimezone` uses the embedded database, as Go does. As in Go, the rules of this year for daylight saving time are applied to all the years of the local time zone.
- **Durability:** files are flushed before the list of parts refers to them, but directories can't be, neither in Go. Go also flushes large files after every write, which the
  port leaves out, since it doesn't change what survives a crash.
- **esrestore** works; the official one failed in our test with "Access is denied" when it synced a restored file.
- **esmctl:** without a terminal it neither asks questions nor shows progress bars, as on Linux. Go does both on Windows.

The examples of this file need these changes in PowerShell: put flags which contain a dot in quotes, such as `"-auth.config=auth.yml"`, use `curl.exe`
instead of `curl`, write each command on one line, and use single quotes inside of queries, as in `"query=cpu_usage_user{host='web01'}"`. Local backups need a drive: `"-dst=fs://C:/backups/victoria-metrics"`.

From Linux, `tools/windows.sh <ssh host> check`, `test` and `build <dir>` run clippy, the tests and a release build on a Windows host over SSH.

## Limiting query CPU usage

To leave CPU time for other programs on the same machine, limit the queries as with VictoriaMetrics:

```bash
esmetrics -search.maxConcurrentRequests=2 -search.maxWorkersPerQuery=3
```

By default up to 2 queries per CPU core run at the same time, at most 16 (without this maximum in `esselect`), and each one uses up to all the cores, at most 32.

## Differences from Go

- **TLS:** the minimum version is TLS 1.2, for the server as well as for outgoing connections. `TLS10` and `TLS11` are accepted
  as the minimum version, but TLS 1.2 is used, and a warning is logged. The ECDHE CBC cipher suites aren't available;
  `-tlsCipherSuites` ignores them with a warning.
- **HTTP/2:** outgoing connections use HTTP/1.1 only; `-promscrape.kubernetes.useHTTP2Client` doesn't enable HTTP/2, it only
  logs a warning. The `proxy_url` of the config is used with and without it.
- **Response compression:** gzip only. Go also sends zstd to clients which don't accept gzip.
- **Profiling:** `/debug/pprof/` has only `cmdline` and `heap`; the other profiles return 404. Use `perf` instead: the release build
  contains line tables. The heap profile works with `go tool pprof http://host:8428/debug/pprof/heap`, but allocations are sampled only from the first request
  for it until the program ends, so the first profile is almost empty: request another one later, or use `heap?seconds=60`, which waits before it
  takes the profile. It shows the memory in use, not all the allocations, and `debug=1` isn't supported. `MALLOC_CONF=prof:false` turns it off.
- **Metrics:** `/metrics` has no `go_*` metrics, as there is no Go runtime. Panels of the official dashboard which use them stay
  empty, and **the official alert `TooHighGoroutineSchedulingLatency` never fires**. Alert on CPU usage or CPU pressure of
  the process instead.
- **Secrets:** they are masked in logs, errors and the shown configs, also where Go prints them.
  The values of `-*.oauth2.endpointParams` are hidden like passwords.
- **Proxy credentials:** the credentials and headers of the proxy settings (`proxy_url`, `proxy_authorization`, `proxy_headers`, ...) are sent only to
  the proxy: in the `CONNECT` request for a tunnel, or in a plain HTTP request which an HTTP(S) proxy forwards. In some cases Go also
  sends them to the destination: through SOCKS5 proxies, after redirects and in service discovery through tunnels, where the
  configured ones are missing in `CONNECT`. A `Proxy-Authorization` set with `headers` is meant for the destination and sent there, as in Go,
  except in a plain HTTP request through a proxy with credentials, which take its place.
- **Other proxy settings:** the TLS settings of the proxy (`proxy_tls_config`) are used only for the connection to it, also after redirects. In Go
  they are also used for the target if a plain HTTP target behind an HTTPS proxy redirects to HTTPS. Service discovery uses
  `proxy_tls_config` for the proxy if it is set, and otherwise `tls_config`; Go always uses `tls_config` there. `server_name` and a `Host` in
  `proxy_headers` don't replace the host of a plain HTTP request sent through the proxy, which Go does.
- **Chunked requests:** lines of trailers must end with CRLF. Go accepts a bare LF. In responses it is accepted here, too.
- **Client connections:** their number is limited to half of the open files limit (`ulimit -n`) and of the thread limits (`ulimit -u`,
  cgroup `pids.max`, `kernel.threads-max`, `kernel.pid_max`, a quarter of `vm.max_map_count`), over all the listeners.
  An `esselect` connection counts as 2. The connections above the limit are closed at once, so the storage doesn't run out of
  files and threads. `vm_rejected_conns_total` counts them, also the ones for which no thread could be started. The tools
  export this metric only after the first rejected connection.
- **Registration of metric names** (`esselect` RPC): names with timestamps outside `1970-01-02..2262-03-31`, the range allowed for samples, are
  skipped, logged and counted in `vm_rows_ignored_total`. Go creates partitions for them, which makes it panic for extreme
  timestamps, either immediately or at the next start.
- **Regular expressions:** functions with a regexp argument (`label_replace`, `label_match`, Graphite `grep`, ...) and relabeling reject regexps which take more
  than 10 MB when compiled, such as `\pL{1000}`, repeated or numeric group names (`(?P<n>a)|(?P<n>b)`, `(?P<1st>a)`), repeated flags
  (`(?ii)a`) and surrogates (`\x{D800}`). Label filters accept them. Go also accepts some repeated strings of more than 3 MB in total,
  which are rejected here with "expression too large".
- **esmauth:** JWT with RSA keys below 2048 bits, or with a PSS salt which isn't as long as the hash, are rejected; RFC 7518 forbids both. Request paths
  with bytes which aren't UTF-8 reach the backend with U+FFFD in their place. With `-requestBufferSize=0` and `-maxRequestBodySizeToRetry=0`,
  requests with a body are never sent to a second backend. `Connection: close` of a client isn't passed on to the backend. A client which leaves
  doesn't cancel dialing a backend, which ends after 30 s at most.
  As in Go, the `nbf` claim of a token is never checked, and `aud` only if `match_claims` names it.
- **esmagent:** the credentials in `-remoteWrite.url` are hidden even with `-remoteWrite.showURL`. The rounding for one URL (`-remoteWrite.roundDigits`,
  `-remoteWrite.significantFigures`) doesn't change the samples sent to the others. A series without samples whose labels exceed
  `-remoteWrite.maxBlockSize` is dropped. The number of connections per remote storage host has no limit of its own.
- **esmalert:** credentials in URLs and headers stay hidden with the `-*.showURL` flags too, credentials in `-external.url` are cut off, and a duration which is too
  long is an error. Headers and params are masked by name, as in Go: a credential in a header like `X-B` is visible in the API. Texts of YAML and
  JSON errors differ. Bytes of a response which aren't UTF-8 are replaced by U+FFFD, which changes the ID of such an alert. Unknown fields inside of `basic_auth`, `oauth2`
  and `tls_config` of `-notifier.config` are errors. Templates don't support complex numbers, `%x` of floats and custom delimiters, and
  `/vmalert/static/` has no directory listing. `-group.maxStartDelay=0` means no delay, while Go panics.
- **esmalert-tool:** it takes about 5 seconds to stop after SIGINT or SIGTERM.
- **esbackup, esrestore:** symlink loops and file names which aren't UTF-8 are errors. Wrong S3 settings, such as an endpoint without a scheme, are
  reported at the start and not at the first request. Requests to the metadata services of the clouds never go through a proxy. See also
  [Cloud storages](#cloud-storages).
- **esmctl:** chunks which cannot be decoded, invalid regexps, retentions which divide by zero and the end of the input at a prompt stop the import with an
  error. Go panics or skips the data silently. Credentials in addresses are masked in the output and replaced by a hash in migration state files, whose names then differ from
  Go's, so a migration started with Go isn't resumed. Invalid headers aren't shown. The points of an OpenTSDB series are sorted by time. Flags don't accept hexadecimal floats.
- **Flushing:** `/internal/force_flush` first waits up to 200 ms for data which was received, but not processed yet: blocks from `esinsert`, and data of Graphite,
  InfluxDB and OpenTSDB clients which have just closed their connection. Connections which stay open make it wait for the 200 ms.
- **Binary:** on Linux it is linked dynamically with glibc (2.34 or newer), while the official binary is static. Below glibc 2.39 `esmctl`,
  `esbackup` and `esrestore` print a harmless warning about a weak version at the start.
- **Time zones:** on Linux `-loggerTimezone` needs the zoneinfo of the system (`/usr/share/zoneinfo`), which Go embeds in its binary.
- **Switching back to Go:** the TSID cache is persisted in another format under Go's name, so Go logs an error about
  `cache/metricName_tsid` when it opens a data directory written here. It is harmless: Go starts with an empty TSID cache.
- **esinsert (cluster):**
  - The response to `/api/v1/import/native` is sent when the storage nodes have the rows, or after 1 s if they don't take them. Go responds earlier.
  - A series whose name is bigger than the buffer for a storage node, or which has a label longer than 65535 bytes, is dropped with a warning. Go panics.
    With `-maxConcurrentInserts=1` the buffer of a request is limited to the one of a node, where Go can panic, too.
- **esselect (cluster):**
  - Results which lack the data of an unavailable `esstorage` node are never cached. Go caches those of instant queries.
  - If the connection to a node breaks during a search and the search is repeated, the samples received before are dropped. Go returns them twice
    unless deduplication is enabled.
  - A block with an inconsistent header received from a node is an error. Go panics on it in `/api/v1/export/native`.
  - Names of labels, tenants in error texts and series of equal rank are sorted, where Go returns them in random order.
  - Multi-tenant queries are listed in `/api/v1/status/top_queries` under the tenant `0:0`. Go shows the tenant of an older query there.
  - Errors of timed out requests to the nodes show the timeout in seconds, without the fraction.

## Cloud storages

esbackup and esrestore use the REST APIs of S3, GCS and Azure Blob Storage without the SDKs, over HTTP/1.1. They were compared with the
official programs on local servers which imitate these APIs, and **never tested with real accounts**. These parts of the SDKs are missing:

- **S3:** credentials from SSO and `aws login` sessions, roles which need an MFA token, access point ARNs as bucket names, dual-stack and FIPS endpoints,
  S3 Express, correction of clock skew, the retry quota over all requests, and SDK settings such as `AWS_MAX_ATTEMPTS`, `AWS_RETRY_MODE`,
  `AWS_DEFAULTS_MODE` and the `services` sections of profiles. Static keys, profiles, `credential_process`, web identity, assumed roles, and the
  credentials of containers and instances work.
- **GCS:** credentials files of the types `external_account`, `external_account_authorized_user`, `impersonated_service_account` and
  `gdch_service_account`, universe domains other than `googleapis.com`, and mTLS endpoints.
- **Azure:** of the default credentials, client certificates, username with password, Azure CLI, Azure Developer CLI, PowerShell, and the managed
  identities of Azure Arc and Service Fabric. A client secret, workload identity, and the managed identities of App Service and VMs work. A
  `Retry-After` with a date is ignored, and one above 2 minutes fails the request.

A listing which S3 answers with status 200 but without XML is an error; the SDK takes it for an empty one.

## Repository layout

```
crates/
├── esmetrics                              # the single-node server
├── esstorage, esinsert, esselect          # the cluster programs
├── esmagent, esmauth, esmalert-tool,
│   esmctl, esbackup, esrestore            # the tools
├── esm-alert                              # esmalert
├── esm-app-{insert,select,storage}        # ingestion, query API with the web interface, and storage of the single-node server
├── metricsql, esm-promql, esm-graphite    # query languages
├── esm-storage, esm-mergeset,
│   esm-encoding                           # storage, inverted index, compression
├── esm-*-cluster, esm-rpc                 # the same with tenants, and the protocol between the nodes
├── esm-protocol, esm-promscrape           # ingestion protocols, relabeling, scraping and service discovery
├── esm-streamaggr, esm-backup,
│   esm-auth-lib, esm-logsql,
│   esm-gotemplate                         # libraries for the tools and the server
└── esm-http, esm-runtime, esm-fs,
    esm-cache, esm-alloc, esm-util,
    esm-testutil                           # HTTP, flags, metrics, files, caches, memory, helpers
bench/                                     # benchmarks and their definitions
docs/                                      # design, status, upgrades, list of the Go tests
tools/                                     # following upstream, and comparing with Go
```

## Contributing

Bug reports, fixes, and benchmark results from other hardware and workloads are welcome.

- **Before a change is ready:** `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` and `cargo fmt --all --check` must pass.
- **Rules for ported code** are in [docs/DESIGN.md](docs/DESIGN.md#porting-rules): the behaviour is Go's, and its tests are ported completely.
- **Code scanning:** [CodeQL](https://github.com/softalink/esmetrics/actions/workflows/codeql.yml) scans every change of `master`. Its badge above is green only if no finding is open: each one is fixed, or reviewed and dismissed with a reason. [SonarQube Cloud](https://sonarcloud.io/summary/overall?id=softalink_esmetrics) scans them too, and shows its findings to everybody. Those which were reviewed and are no problem are listed with the reasons in [sonar-project.properties](sonar-project.properties).
- **Claims about speed** need runs with the tools in `bench/`.
- **Contact:** [info@softalink.com](mailto:info@softalink.com) or GitHub issues.

### Development

- [docs/DESIGN.md](docs/DESIGN.md): goals, porting rules and design; [docs/STATUS.md](docs/STATUS.md): progress and open items.
- [docs/UPGRADING.md](docs/UPGRADING.md): how this repository follows VictoriaMetrics, by hand or automatically. Every port is tested, benchmarked against Go on Linux and Windows, and scanned before it gets to `master`, which is the port of its `master`. Tags are ports of its tags, and the file `UPSTREAM` has the exact commits.
- Some tools compare with the original. `tools/upstream.py fetch` downloads the Go sources and the official programs of the ported version to
  `~/esmetrics-ref/<version>`. It needs Go, Git and about 1.2 GB. `VM_REF` selects another Go tree for some of the tools.

  | Tool | Purpose |
  |---|---|
  | `tools/upstream.py` | finds, downloads and starts the port of what is new upstream, and accepts it |
  | `tools/gates.sh` | runs all the checks which decide whether a port is complete, except for benchmarks |
  | `tools/test_manifest.py check` | every Go test of the finished parts has a port or a written exclusion; lists the tests still to do |
  | `tools/apptest.sh <binary or directory>` | Go's integration tests against the single-node binary or the cluster programs; needs Go |
  | `tools/compare_responses.py` | responses of the Go and Rust binaries to the same requests |
  | `tools/compare_cluster_tsbs.py` | the same for the TSBS queries to a Go and a Rust cluster |
  | `tools/compare_esmagent.py` | behaviour of the Go and Rust vmagent, including `-help` and metrics |
  | `tools/compare_esmctl.py` | output, state files and requests of the Go and Rust vmctl |
  | `tools/compare_help.py` | all the programs build in release mode, start, and have the `-help` of the official ones, except for a list of names |
  | `tools/cluster_compat.py`, `tools/esinsert_compat.py`, `tools/esselect_compat.py` | `esstorage`, `esinsert` or `esselect` does the same as the official one in a cluster of official nodes |
  | `tools/mixed_cluster.py` | clusters of official and Rust programs in every combination keep all the data of several tenants and return equal results, also when a node dies |
  | `tools/zstd_cross_check/run.sh` | zstd frames are readable by both Go decoders; needs Go |
  | `tools/windows.sh` | builds, checks or tests the working tree on a Windows host |
  | `tools/third_party_licenses.py` | regenerates `THIRD_PARTY_LICENSES.txt` |
  | `bench/orphan_samples.py`, `bench/crash_loss.py` | what `kill -9` loses |

**Contributors**: EsMetrics is developed by **Softalink LLC**, with **Claude** (Anthropic) as an engineering contributor.

## Security

If you believe you've found a vulnerability, please email [info@softalink.com](mailto:info@softalink.com) rather than opening a public issue. We'll respond promptly
and credit reporters.

The code was reviewed for access to data, credentials, injection and unsafe code by AI agents, which read the code without running it. The findings are fixed. No
human has reviewed it, and **crashes caused by hostile input weren't reviewed**: a panic ends the whole process. Don't expose the programs to
untrusted clients.

These properties are the same as in Go, but easy to miss:

- `extra_label` and `extra_filters[]`, which a proxy in front may add to enforce filters, are ignored by `/metrics/find`, `/metrics/expand`,
  `/metrics/index.json`, `/tags`, `/tags/<tag_name>`, `/api/v1/series/count`, `/api/v1/metadata`, `/api/v1/status/active_queries`,
  `/api/v1/status/top_queries` and `/api/v1/status/metric_names_stats`. They show data or queries of all the tenants separated this way, so the
  proxy must block them.
- `-vmselectAddr` has no authentication: whoever can connect to it can read all the data. Restrict the access to it. In a cluster this also
  concerns `-vminsertAddr` and `-clusternativeListenAddr`, and the programs trust the tenant in the URL or in the headers of a request.
- In the multitenant mode of esselect, several `extra_filters[]` are split into their tenants and their other filters. So "tenant 1 with team a, or
  tenant 2 with team b" also allows tenant 1 with team b. A proxy should enforce the filters of one tenant per request.
- Tenant `0:0` sees the texts of multitenant queries in its active and top queries. The status pages without a tenant in the path, `/admin/tenants` and the proxy
  to esmalert show the data of all the tenants, so the proxy in front must restrict them.

## Scope

The port covers the open source programs listed in [Programs](#programs). Not ported: `vmgateway`, the other features of the enterprise version, and VictoriaLogs. The web interface is
the one of VictoriaMetrics with the names and the logo of EsMetrics.

## License

Apache License 2.0, see [LICENSE](LICENSE), [NOTICE](NOTICE) and [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt). Ship these files with the binaries.

EsMetrics is a derivative work of [VictoriaMetrics](https://github.com/VictoriaMetrics/VictoriaMetrics), Copyright 2019-2026 VictoriaMetrics, Inc. The
modifications and new parts are Copyright 2026 Softalink LLC, under the same license. Other parts belong to the authors named in NOTICE and
THIRD_PARTY_LICENSES.txt.

The programs, the web interface and the logo have EsMetrics' own names. The names and logos of VictoriaMetrics belong to their owner. The names are used here only to describe the origin and compatibility,
and where existing setups depend on them, see [Coming from VictoriaMetrics](#coming-from-victoriametrics). So do modules which are named after formats and commands of VictoriaMetrics, such as `vmimport` and `vm_native`.
