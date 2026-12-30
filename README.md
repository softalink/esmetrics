# esmetrics

An unofficial port of [VictoriaMetrics](https://github.com/VictoriaMetrics/VictoriaMetrics) v1.159.0-12-gdc941f10 to Rust: a
time series database with the same flags, HTTP API, ingestion protocols, scraping, web interface and on-disk format. Besides the
single-node server there are the programs of the cluster version (`vmstorage`, `vminsert`, `vmselect`), which also work together
with the official ones, and the tools of the release, see [Programs](#programs).
It isn't affiliated with or endorsed by the VictoriaMetrics authors.

The project isn't ready for production use: see the open items in [docs/STATUS.md](docs/STATUS.md), some of which are
security-related.

## Build, test, run

Linux and Windows on x86-64 are tested; see [Windows](#windows) for the latter. A Rust toolchain with edition 2024 (1.101 is used for development) and a C compiler are needed.

```bash
cargo build --release --locked          # the programs below, in target/release
cargo test --workspace
target/release/victoria-metrics -storageDataPath=victoria-metrics-data -retentionPeriod=1y
curl -d 'foo{a="b"} 42' http://localhost:8428/api/v1/import/prometheus
curl 'http://localhost:8428/api/v1/query?query=foo'
```

Run with `-help` for all the flags. The [VictoriaMetrics docs](https://docs.victoriametrics.com/victoriametrics/) apply, except
for the differences below.

## Programs

| Program | Purpose |
|---|---|
| `victoria-metrics` | the single-node server |
| `vmstorage`, `vminsert`, `vmselect` | the cluster version: storing the data, distributing the ingested data among the storage nodes, and querying them |
| `vmagent` | collects metrics by scraping and all the push protocols, relabels, aggregates, and sends them to remote storages |
| `vmauth` | an HTTP proxy which authorizes, routes and balances requests |
| `vmalert` | evaluates alerting and recording rules |
| `vmalert-tool` | unit tests for these rules |
| `vmctl` | migrates data from OpenTSDB, InfluxDB, Prometheus, Thanos, Mimir, remote read and VictoriaMetrics |
| `vmbackup`, `vmrestore` | backups of snapshots to a directory, S3, GCS or Azure Blob Storage, and restoring them |

They have the flags of the official programs. Official and ported programs can be mixed in a cluster.

## Compatibility

Data directories of Go v1.159.0-12-gdc941f10 can be opened, and Go v1.159.0-12-gdc941f10 can open directories written by this port. Make a backup first.
The same holds for the on-disk queues of vmagent and for backups: each side continues and restores those of the other.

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
  A `vmselect` connection counts as 2. The connections above the limit are closed at once, so the storage doesn't run out of
  files and threads. `vm_rejected_conns_total` counts them, also the ones for which no thread could be started. The tools
  export this metric only after the first rejected connection.
- **Registration of metric names** (`vmselect` RPC): names with timestamps outside `1970-01-02..2262-03-31`, the range allowed for samples, are
  skipped, logged and counted in `vm_rows_ignored_total`. Go creates partitions for them, which makes it panic for extreme
  timestamps, either immediately or at the next start.
- **Regular expressions:** functions with a regexp argument (`label_replace`, `label_match`, Graphite `grep`, ...) and relabeling reject regexps which take more
  than 10 MB when compiled, such as `\pL{1000}`, repeated or numeric group names (`(?P<n>a)|(?P<n>b)`, `(?P<1st>a)`), repeated flags
  (`(?ii)a`) and surrogates (`\x{D800}`). Label filters accept them. Go also accepts some repeated strings of more than 3 MB in total,
  which are rejected here with "expression too large".
- **vmauth:** JWT with RSA keys below 2048 bits, or with a PSS salt which isn't as long as the hash, are rejected; RFC 7518 forbids both. Request paths
  with bytes which aren't UTF-8 reach the backend with U+FFFD in their place. With `-requestBufferSize=0` and `-maxRequestBodySizeToRetry=0`,
  requests with a body are never sent to a second backend. `Connection: close` of a client isn't passed on to the backend. A client which leaves
  doesn't cancel dialing a backend, which ends after 30 s at most.
  As in Go, the `nbf` claim of a token is never checked, and `aud` only if `match_claims` names it.
- **vmagent:** the credentials in `-remoteWrite.url` are hidden even with `-remoteWrite.showURL`. The rounding for one URL (`-remoteWrite.roundDigits`,
  `-remoteWrite.significantFigures`) doesn't change the samples sent to the others. A series without samples whose labels exceed
  `-remoteWrite.maxBlockSize` is dropped. The number of connections per remote storage host has no limit of its own.
- **vmalert:** credentials in URLs and headers stay hidden with the `-*.showURL` flags too, credentials in `-external.url` are cut off, and a duration which is too
  long is an error. Headers and params are masked by name, as in Go: a credential in a header like `X-B` is visible in the API. Texts of YAML and
  JSON errors differ. Bytes of a response which aren't UTF-8 are replaced by U+FFFD, which changes the ID of such an alert. Unknown fields inside of `basic_auth`, `oauth2`
  and `tls_config` of `-notifier.config` are errors. Templates don't support complex numbers, `%x` of floats and custom delimiters, and
  `/vmalert/static/` has no directory listing. `-group.maxStartDelay=0` means no delay, while Go panics.
- **vmalert-tool:** it takes about 5 seconds to stop after SIGINT or SIGTERM.
- **vmbackup, vmrestore:** symlink loops and file names which aren't UTF-8 are errors. Wrong S3 settings, such as an endpoint without a scheme, are
  reported at the start and not at the first request. Requests to the metadata services of the clouds never go through a proxy. See also
  [Cloud storages](#cloud-storages).
- **vmctl:** chunks which cannot be decoded, invalid regexps, retentions which divide by zero and the end of the input at a prompt stop the import with an
  error. Go panics or skips the data silently. Credentials in addresses are masked in the output and replaced by a hash in migration state files, whose names then differ from
  Go's, so a migration started with Go isn't resumed. Invalid headers aren't shown. The points of an OpenTSDB series are sorted by time. Flags don't accept hexadecimal floats.
- **Flushing:** `/internal/force_flush` first waits up to 200 ms for data which was received, but not processed yet: blocks from `vminsert`, and data of Graphite,
  InfluxDB and OpenTSDB clients which have just closed their connection. Connections which stay open make it wait for the 200 ms.
- **Binary:** on Linux it is linked dynamically with glibc (2.34 or newer), while the official binary is static.
- **Time zones:** on Linux `-loggerTimezone` needs the zoneinfo of the system (`/usr/share/zoneinfo`), which Go embeds in its binary.
- **Switching back to Go:** the TSID cache is persisted in another format under Go's name, so Go logs an error about
  `cache/metricName_tsid` when it opens a data directory written here. It is harmless: Go starts with an empty TSID cache.
- **vminsert (cluster):**
  - The response to `/api/v1/import/native` is sent when the storage nodes have the rows, or after 1 s if they don't take them. Go responds earlier.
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

## Cloud storages

vmbackup and vmrestore use the REST APIs of S3, GCS and Azure Blob Storage without the SDKs, over HTTP/1.1. They were compared with the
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

## Windows

All the programs build natively with the MSVC toolchain, and need neither WSL nor the Visual C++ redistributable: `cargo build --release --locked` in a shell
where the C++ build tools of Visual Studio are installed. Only Windows Server 2025 with NTFS was tested. Deleting a snapshot
needs a system which can delete links to files in use; this one can, older versions weren't tried. On Windows:

- **Stopping:** Ctrl+C, Ctrl+Break and closing the console stop a program gracefully, `taskkill /f` doesn't. The programs aren't Windows services themselves, as those of Go.
- **Reloading:** there is no SIGHUP, so configs are reloaded with `/-/reload` and the `*CheckInterval` flags.
- **Snapshots:** creating them, and so `vmbackup`, needs the right to create symlinks, which administrators and users in the developer mode have. Without it the request fails; Go panics.
- **Heap profiles** aren't available, since the allocator is mimalloc there. `/debug/pprof/heap` returns an error.
- **Time zones:** `-loggerTimezone` uses the embedded database, as Go does. As in Go, the rules of this year for daylight saving time are applied to all the years of the local time zone.
- **Durability:** files are flushed before the list of parts refers to them, but directories can't be, neither in Go. Go also flushes large files after every write, which the
  port leaves out, since it doesn't change what survives a crash.
- **vmrestore** works; the official one of v1.159.0 fails with "Access is denied" when it syncs a restored file.
- **vmctl:** without a terminal it neither asks questions nor shows progress bars, as on Linux. Go does both on Windows.

`tools/windows.sh <ssh host> build|check|test` does this on a Windows host over SSH.

## Performance

On TSBS cpu-only (4000 hosts, 3 days, 1.04 billion samples), medians of 3 runs against the official v1.159.0 binaries. The cluster is one vminsert,
two vmstorage and one vmselect on one machine, and its numbers are sums over the four processes:

| | Single-node: Go | Rust | Cluster: Go | Rust |
|---|---|---|---|---|
| CPU, load | 2087 s | 355 s | 2526 s | 1438 s |
| CPU, queries | 887 s | 374 s | 1026 s | 465 s |
| Peak RSS | 1149 MB | 888 MB | 2920 MB | 1843 MB |
| Storage, settled / merged | 427 / 378 MB | 362 / 312 MB | 454 / 393 MB | 359 / 328 MB |

The same on Windows Server 2025, both natively, against the official windows-amd64 binaries. Working sets stand for the RSS:

| | Single-node: Go | Rust | Cluster: Go | Rust |
|---|---|---|---|---|
| CPU, load | 2093 s | 398 s | 2829 s | 1640 s |
| CPU, queries | 967 s | 407 s | 1224 s | 522 s |
| Peak working set / private / commit | 1149 / 1098 / 1157 MB | 1045 / 725 / 999 MB | 3114 / 1945 / 2763 MB | 2343 / 1458 / 2474 MB |
| Storage, settled / merged | 438 / 380 MB | 350 / 312 MB | 432 / 389 MB | 361 / 328 MB |

The results depend on the workload. With other data, load CPU is about 0.55-0.7x of Go's and the storage size is about the same.
[bench/README.md](bench/README.md) defines the comparison and lists other workloads.

## Security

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
- In the multitenant mode of vmselect, several `extra_filters[]` are split into their tenants and their other filters. So "tenant 1 with team a, or
  tenant 2 with team b" also allows tenant 1 with team b. A proxy should enforce the filters of one tenant per request.
- Tenant `0:0` sees the texts of multitenant queries in its active and top queries. The status pages without a tenant in the path, `/admin/tenants` and the proxy
  to vmalert show the data of all the tenants, so the proxy in front must restrict them.

## Development

- [docs/DESIGN.md](docs/DESIGN.md): goals, porting rules and design; [docs/STATUS.md](docs/STATUS.md): progress and open items.
- [docs/UPGRADING.md](docs/UPGRADING.md): how this repository follows VictoriaMetrics, by hand or automatically. `master` is the port of its `master`, tags of its tags, and the file `UPSTREAM` has the exact commits.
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
  | `tools/compare_vmagent.py` | behaviour of the Go and Rust vmagent, including `-help` and metrics |
  | `tools/compare_vmctl.py` | output, state files and requests of the Go and Rust vmctl |
  | `tools/compare_help.py` | all the programs build in release mode, start, and have the `-help` of the official ones |
  | `tools/cluster_compat.py`, `tools/vminsert_compat.py`, `tools/vmselect_compat.py` | a Rust `vmstorage`, `vminsert` or `vmselect` does the same as the official one in a cluster of official nodes |
  | `tools/mixed_cluster.py` | clusters of official and Rust programs in every combination keep all the data of several tenants and return equal results, also when a node dies |
  | `tools/zstd_cross_check/run.sh` | zstd frames are readable by both Go decoders; needs Go |
  | `tools/windows.sh` | builds, checks or tests the working tree on a Windows host |
  | `tools/third_party_licenses.py` | regenerates `THIRD_PARTY_LICENSES.txt` |
  | `bench/orphan_samples.py`, `bench/crash_loss.py` | what `kill -9` loses |

## License

Apache License 2.0, see [LICENSE](LICENSE), [NOTICE](NOTICE) and [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt).
Ship these files with the binaries.
