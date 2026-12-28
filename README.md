# esmetrics

An unofficial port of [VictoriaMetrics](https://github.com/VictoriaMetrics/VictoriaMetrics) v1.159.0 to Rust: a
time series database with the same flags, HTTP API, ingestion protocols, scraping, web interface and on-disk format. Besides the
single-node server there are the programs of the cluster version (`vmstorage`, `vminsert`, `vmselect`), which also work together
with the official ones.
It isn't affiliated with or endorsed by the VictoriaMetrics authors.

The project isn't ready for production use: see the open items in [docs/STATUS.md](docs/STATUS.md), some of which are
security-related.

## Build, test, run

Only Linux on x86-64 is tested. A Rust toolchain with edition 2024 (1.101 is used for development) and a C compiler are needed.

```bash
cargo build --release --locked          # target/release/{victoria-metrics,vmstorage,vminsert,vmselect,...}
cargo test --workspace
target/release/victoria-metrics -storageDataPath=victoria-metrics-data -retentionPeriod=1y
curl -d 'foo{a="b"} 42' http://localhost:8428/api/v1/import/prometheus
curl 'http://localhost:8428/api/v1/query?query=foo'
```

Run with `-help` for all the flags. The [VictoriaMetrics docs](https://docs.victoriametrics.com/victoriametrics/) apply, except
for the differences below.

## Compatibility

Data directories of Go v1.159.0 can be opened, and Go v1.159.0 can open directories written by this port. Make a backup first.

## Differences from Go

- **TLS:** the minimum version is TLS 1.2, for the server as well as for outgoing connections. `TLS10` and `TLS11` are accepted
  as the minimum version, but TLS 1.2 is used, and a warning is logged. The ECDHE CBC cipher suites aren't available;
  `-tlsCipherSuites` ignores them with a warning.
- **HTTP/2:** outgoing connections use HTTP/1.1 only; `-promscrape.kubernetes.useHTTP2Client` doesn't enable HTTP/2, it only
  logs a warning. The `proxy_url` of the config is used with and without it.
- **Response compression:** gzip only. Go also sends zstd to clients which don't accept gzip.
- **Profiling:** `/debug/pprof/` has only `cmdline`; the other profiles return 404. Use `perf` instead: the release build
  contains line tables.
- **Metrics:** `/metrics` has no `go_*` metrics, as there is no Go runtime. Panels of the official dashboard which use them stay
  empty, and **the official alert `TooHighGoroutineSchedulingLatency` never fires**. Alert on CPU usage or CPU pressure of
  the process instead.
- **Secrets:** they are masked in logs, errors and the shown configs, also where Go prints them.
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
  A `vmselect` connection counts as 4. The connections above the limit are closed at once, so the storage doesn't run out of
  files and threads. `vm_rejected_conns_total` counts them, also the ones for which no thread could be started.
- **Registration of metric names** (`vmselect` RPC): names with timestamps outside `1970-01-02..2262-03-31`, the range allowed for samples, are
  skipped, logged and counted in `vm_rows_ignored_total`. Go creates partitions for them, which makes it panic for extreme
  timestamps, either immediately or at the next start.
- **Regular expressions:** functions with a regexp argument (`label_replace`, `label_match`, Graphite `grep`, ...) and relabeling reject regexps which take more
  than 10 MB when compiled, such as `\pL{1000}`, repeated or numeric group names (`(?P<n>a)|(?P<n>b)`, `(?P<1st>a)`), repeated flags
  (`(?ii)a`) and surrogates (`\x{D800}`). Label filters accept them. Go also accepts some repeated strings of more than 3 MB in total,
  which are rejected here with "expression too large".
- **Binary:** it is linked dynamically with glibc (2.34 or newer), while the official binary is static.
- **Time zones:** `-loggerTimezone` needs the zoneinfo of the system (`/usr/share/zoneinfo`), which Go embeds in its binary.
- **Switching back to Go:** the TSID cache is persisted in another format under Go's name, so Go logs an error about
  `cache/metricName_tsid` when it opens a data directory written here. It is harmless: Go starts with an empty TSID cache.

- **vminsert (cluster):**
  - A series whose name is bigger than the buffer for a storage node, or which has a label longer than 65535 bytes, is dropped with a warning. Go panics.
    With `-maxConcurrentInserts=1` the buffer of a request is limited to the one of a node, where Go can panic, too.
- **vmselect (cluster):**
  - Results which lack the data of an unavailable `vmstorage` node are never cached. Go caches those of instant queries.
  - If the connection to a node breaks during a search and the search is repeated, the samples received before are dropped. Go returns them twice
    unless deduplication is enabled.
  - A block with an inconsistent header received from a node is an error. Go panics on it in `/api/v1/export/native`.
  - Names of labels, tenants in error texts and series of equal rank are sorted, where Go returns them in random order.
  - Multi-tenant queries are listed in `/api/v1/status/top_queries` under the tenant `0:0`. Go shows the tenant of an older query there.
  - Errors of timed out requests to the nodes show the timeout in seconds, without the fraction.

## Performance

On TSBS cpu-only (4000 hosts, 3 days, 1.04 billion samples), medians of 3 runs against the official v1.159.0 binary:

| | Go | Rust |
|---|---|---|
| CPU, load | 2089 s | 357 s |
| CPU, queries | 882 s | 374 s |
| Peak RSS | 1133 MB | 890 MB |
| Storage, settled / merged | 436 / 377 MB | 362 / 313 MB |

The results depend on the workload. With other data, load CPU is about 0.55-0.7x of Go's and the storage size is about the same.
[bench/README.md](bench/README.md) defines the comparison and lists other workloads.

## Security

There was no complete security review yet. Don't expose the server to untrusted clients.

Two properties are the same as in Go, but easy to miss:

- `extra_label` and `extra_filters[]`, which a proxy in front may add to enforce filters, are ignored by `/metrics/find`, `/metrics/expand`,
  `/metrics/index.json`, `/tags`, `/tags/<tag_name>`, `/api/v1/series/count`, `/api/v1/metadata`, `/api/v1/status/active_queries`,
  `/api/v1/status/top_queries` and `/api/v1/status/metric_names_stats`. They show data or queries of all the tenants separated this way, so the
  proxy must block them.
- `-vmselectAddr` has no authentication: whoever can connect to it can read all the data. Restrict the access to it. In a cluster this also
  concerns `-vminsertAddr` and `-clusternativeListenAddr`, and the programs trust the tenant in the URL or in the headers of a request.

## Development

- [docs/DESIGN.md](docs/DESIGN.md): goals, porting rules and design; [docs/STATUS.md](docs/STATUS.md): progress and open items.
- Some tools compare with the original. They expect this layout, where `VM_REF` overrides the first path for some of them:

  ```bash
  mkdir -p ~/esmetrics-ref/ext ~/esmetrics-ref/release
  git clone -b v1.159.0 --depth 1 https://github.com/VictoriaMetrics/VictoriaMetrics ~/esmetrics-ref/VictoriaMetrics
  git clone -b v1.159.0-cluster --depth 1 https://github.com/VictoriaMetrics/VictoriaMetrics ~/esmetrics-ref/VictoriaMetrics-cluster
  git clone https://github.com/VictoriaMetrics/metricsql ~/esmetrics-ref/ext/metricsql   # the version from go.mod
  # the official release binary, victoria-metrics-prod, goes to ~/esmetrics-ref/release
  # those of v1.132.0 and v1.157.0 go to ~/esmetrics-ref/release/victoria-metrics-linux-amd64-<version>[-cluster], see tools/apptest.sh
  ```

  | Tool | Purpose |
  |---|---|
  | `tools/test_manifest.py check` | every Go test of the finished parts has a port or a written exclusion; lists the tests still to do |
  | `tools/apptest.sh <binary or directory>` | Go's integration tests against the single-node binary or the cluster programs; needs Go |
  | `tools/compare_responses.py` | responses of the Go and Rust binaries to the same requests |
  | `tools/cluster_compat.py`, `tools/vminsert_compat.py`, `tools/vmselect_compat.py` | a Rust `vmstorage`, `vminsert` or `vmselect` does the same as the official one in a cluster of official nodes |
  | `tools/mixed_cluster.py` | clusters of official and Rust programs in every combination keep all the data of several tenants and return equal results, also when a node dies |
  | `tools/zstd_cross_check/run.sh` | zstd frames are readable by both Go decoders; needs Go |
  | `tools/third_party_licenses.py` | regenerates `THIRD_PARTY_LICENSES.txt` |
  | `bench/orphan_samples.py`, `bench/crash_loss.py` | what `kill -9` loses |

## License

Apache License 2.0, see [LICENSE](LICENSE), [NOTICE](NOTICE) and [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt).
Ship these files with the binary.
