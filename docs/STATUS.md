# Status ledger (source of truth; update after every wave)

| Wave | Content | State |
|---|---|---|
| 0 | Go baseline, profiles, storage experiment, test manifest | done |
| 1 | Foundation crates: util, runtime, encoding, fs, cache, metricsql | done, reviewed: 242/978 tests ported |
| 2 | Vertical slice: mergeset, storage, http, influx ingest, promql + query_range -> TSBS runs | done |
| 3 | Breadth: other protocols, relabel, promscrape + discovery, streamaggr, graphite, UI | done |
| 4 | apptest suite, Go/Rust response and on-disk equivalence | done |
| 5 | Tuning until every benchmark metric beats Go; final 3-day confirmation | done |
| 6-10 | The rest of the release, see docs/PLAN-FULL-RELEASE.md | done |

## Log
- 2026-12-26: Go baseline run go-1 (`~/esmetrics-ref/work/result-go-1.json`). Still to do: 2 more Go runs, alternating with Rust.
- 2026-12-26: Wave 1 merged. On real TSBS series the encoder gives 2.27 bits/sample (Go 2.76-2.81); unmarshal 0.73 ns/sample.
  Open from wave 1: https password sources (vm-http provides TLS, hook it into vm_runtime::fscore); logger StdErrorLogger;
  monotonic durations; appmetrics start time; a few low findings listed in the wave 1 workflow output.
- 2026-12-26: Security review of vm-http, REQUIRED before wave 2a counts as merged: (1) `/debug/pprof/cmdline` must redact secret flags
  (both `-flag=value` and `-flag value`); (2) `get_request_uri` must mask `authKey` in the query string for every method, including
  percent-encoded spellings of the key. Go has both leaks; the port deliberately differs.
- 2026-12-26: Second security review of vm-http, also REQUIRED at merge: (3) promauth: mask the inline TLS `key` when marshaling config, and
  secret-bearing `headers` / `proxy_headers` / `endpoint_params` values, unless a ported Go test pins the raw output (then record that);
  config-reload comparison must use the unmasked value, so a changed key is still noticed. (4) promauth errors must not print
  `bearer_token` / `credentials` values; auth digests must not carry plaintext secrets.
- 2026-12-26: (5) proxy.rs: proxy_url errors must not echo userinfo; use the redacted URL.
- 2026-12-26: (6) pushmetrics.rs: push errors and `Pusher::new` errors must use the redacted URL.
- 2026-12-26: (7) awsapi/config.rs: credential responses (metadata, AssumeRole) must not be echoed in errors; report the length instead.
- 2026-12-26: Wave 2a merged (mergeset, storage data layer, http, protocol, promql). Security items (1)-(7) above assigned to the wave 3a hardening track.
  Must be honoured by the app layer: call Deadline::cancel on client disconnect; netstorage must never return partial results as success.
- 2026-12-26: Check when merging vm-promscrape: (8) config masking must match secret names by pattern (`*_token`, `*_secret`, `*_password`, e.g.
  `application_credential_secret`, `yandex_passport_oauth_token`), not only by list; (9) redact userinfo in every string value that
  contains `://` (`files`, `scrape_config_files`, `api_server`, ...).
- 2026-12-26: Check when merging vm-promscrape: (10) no discovery package may echo API response bodies in errors (Vultr returns `default_password`);
  report the size instead; (11) ec2 availability-zone warnings must redact configured endpoints.
- 2026-12-26: REQUIRED when merging vm-promscrape: (12) relabel_debug/html.rs: the target id is written into an `onclick` JS string (reflected XSS; HTML
  escaping doesn't help there). Use a plain link with a percent-encoded id. (13) Link target URLs only when they are http(s). Check the
  other HTML pages (targets, service discovery, graphite, expand-with-exprs) for values in JS or URL contexts.
- 2026-12-26: Wave 2b (storage core) and wave 3a (hardening, streamaggr, promscrape, graphite) merged. Verified in code: items (1)-(9) done;
  (10)-(13) still OPEN after the merge, assigned to a focused fix agent.
- 2026-12-26: Items (10)-(13) done, reviewed independently and merged. New items from that review: (14) scrape errors (vm-promscrape client.rs) and
  (15) pushmetrics errors echo response bodies, which can reflect our own credentials; (16) validate `jsonp` callbacks in vm-graphite, add nosniff.
- 2026-12-26: Items (14)-(16) and the other review follow-ups merged (not yet reviewed in a fresh context; include them in the final security review).
  Known low item: Prometheus parse errors quote the offending line, so a target that echoes our request headers with status 200 can show
  its token in the log and on /targets.
- 2026-12-26: First full TSBS run of the Rust binary (`rust-early`, single run, machine not idle, app layer still in review; compare with
  `bench/compare.py go-1 rust-early`): load CPU 101 s vs 666, query CPU 415 vs 781, peak RSS 920 MB vs 1078, storage 151/105 MB vs 192/130,
  ingest 9.3 M/s vs 2.05. To tune: average RSS 691 vs 670 MB, cpu-max-all-8 latency 8.7 vs 7.5 ms, short queries only at parity.
- 2026-12-26: App layer merged: 977/978 Go tests ported, 1 excluded, 0 ignored; 47/47 apptest TestSingle* pass; 8300 TSBS responses byte-identical.
  jemalloc is now the allocator: 4000-host peak RSS 437 MB (glibc 611, Go 1078; load plus 40 double-groupby-5 queries).
  Next: promscrape wiring (agent), then 3 alternating Go/Rust runs on an idle machine, then the 3-day confirmation and a final audit.
- 2026-12-26: PROVISIONAL benchmark round r1 (commit 06a0cfc, the binary before the crash-loss fix, so the durability guard rail fails; 3 alternating runs, idle machine, cpu-only 4000 hosts, 1 day; medians Go -> Rust; ranges never
  overlap): load CPU 671 -> 113 s, query CPU 807 -> 359 s, peak RSS 1049 -> 600 MB (anon 1027 -> 477), storage settled 190 -> 131 MB,
  merged 129 -> 106 MB, ingest 2.03 -> 12.5 M/s, all 11 query types faster (0.44x-0.94x).
- Guard rails: the official Go binary read the Rust-written data dir: 40000 series, 345.6M samples identical to its own. Crash test
  (`bench/crash_loss.py`, kill -9 at random times): same loss window as Go (max 11.5 s both). It showed holes (older rows lost while newer
  survived), because raw-row shards flushed on separate schedules; fixed by flushing all shards together.
- Next: independent final audit, fixes, then the final 3-run benchmark on the default 3-day dataset with the final binary.
- 2026-12-26: At the user's request, all benchmark and audit work runs on the host agent-2.home (same CPU and RAM as the first host). The repo is the
  git remote `agent-2`; sources, tools, datasets and earlier results are in `~/esmetrics-ref` there; `. ~/esmetrics-ref/env.sh` sets up cargo and go.
  The first audit run was interrupted without results and was restarted there. Go baselines must be re-run on agent-2.home for the final comparison.
- 2026-12-26: Final audit on agent-2.home: tests, completeness and benchmark audits finished; robustness is running. The SECURITY audit did NOT
  finish (stopped by a safety classifier), so items (14)-(16) and the promscrape wiring still have no fresh security review. Its saved logs
  (`~/esmetrics-ref/review/final-security-work/run`) show crashes; each kills the whole process. OPEN, fix before the final benchmark:
  (17) CRITICAL (fixed, see 2026-12-27): very long regexes in label filters overflow the stack of an `http-conn` thread (`dp/log`). Go stays up or returns an
  error; compare. Bound the recursion in parsing, simplification, compilation and drop, and return an ordinary error.
  (18) HIGH (fixed, see 2026-12-27): rows from the vmselect RPC test with extreme timestamps reach partition creation with a saturated month name (`small/-292275055_05`)
  and panic in `must_mkdir_fail_if_exist` (`T1/log-crash-rpc-2`). Check what Go does with the same timestamps, on every ingestion path.
  (19) HIGH (fixed, see 2026-12-27): running out of threads (`fl/log`, `failed to spawn thread`) or of file descriptors (`fl3/log`, `cannot create file`) under
  many connections aborts the process. Raise RLIMIT_NOFILE as Go does, cap connections below the limits, and shed load instead of panicking.
- 2026-12-27: Findings of the tests, completeness, robustness and benchmark audits fixed (branch fix-audit):
  - RLIMIT_NOFILE is raised on startup as in Go. The rest of (19) is fixed separately, see below.
  - Samples could survive `kill -9` without the index entries of their day (Go has this too). Rows now reach the disk after their
    index entries, see Durability in DESIGN.md. `bench/orphan_samples.py`: 9 of 48 trials had orphans before, 0 of 48 now. No
    measurable cost: load CPU 6.86 -> 6.95 s with churn, 7.49 -> 7.56 s with remote write, TSBS with 100 hosts equal.
    Snapshots could also miss index items which other threads were flushing; fixed together with it.
  - Correction of the test count above: 975 of 978 Go tests are ported and 3 are excluded. Two tests of builds without cgo were
    counted as ported, although their expectations differ from the cgo variants. Three more (zstd) share a Rust test with
    the cgo variant, and their contents are the same.
  - Weakened ports restored: rounds of the labels compressor race test, `lookup_env`, `series_limit: 0`, time limits.
  - zstd frames are checked with both Go decoders by `tools/zstd_cross_check/run.sh`; the unit tests compare with the checked frames.
    There is no second decoder in the test suite itself.
  - Unsupported TLS versions and cipher suites are logged. README lists the differences from Go. License files are added.
  - The benchmark results of TSBS don't apply to other data: with remote write, load CPU is 0.56x of Go, and storage is at
    parity for most kinds of values. See bench/README.md.
  - The full-scale benchmark was re-run for both sides, see the final results below.
- 2026-12-27: Items (17), (18) and (19) fixed (branch fix-stability):
  - (17) DONE. The parser already limits the height of the tree, as in Go; two recursions didn't depend on it. The extraction of "or" values
    recursed once per item of a concatenation; now it is a loop, so such patterns work as in Go. Factoring of nested common prefixes
    (`ab|aab|aaab|...`) recursed before the check of the height; the parser stops at the same height with the same error now. (Queries
    didn't return this error yet, see the follow-ups.) `crates/vm-util/tests/regex_stack.rs` runs these and the deepest accepted trees.
  - (18) DONE. Go has this bug too: `RegisterMetricNames` checks no timestamps, panics for extreme ones, and can't open the partitions of
    years outside 0..9999 after a restart. All the other callers derive the partition from the current time or from checked samples. Names
    with timestamps outside `MIN_UNIX_MILLI..=MAX_UNIX_MILLI` are skipped now. As in Go, the retention isn't checked there.
  - (19) DONE for client connections: all the listeners share one limit, see `vm_http::netutil::connslots` and README. A connection without a
    thread is closed, counted and logged with throttling. As in Go, the process still aborts if a background thread can't be started, e.g.
    when other processes of the user take all the threads.
- 2026-12-27: Follow-ups of the review of (17) and (19) fixed (branch fix-stability):
  - Label filters, `label_replace`, relabeling and Graphite functions accept and reject regexps with the parser of `regexutil` now, which is a port of
    Go's, so they return Go's errors. Before, `metricsql` relied on the limits of the `regex` crate. So `!~` with a pattern rejected
    only by Go's parser returned every series and `=~` none, and valid groups nested deeper than 250 were rejected.
    Label filters aren't compiled by the `regex` crate for validation anymore. The names of the scripts added in Unicode 17 also work in
    filters now, since both parsers share one table. `tools/compare_payloads.py` has requests for all of this.
  - As in Go, `simplify` in `regexutil` still treats an invalid regexp as a literal. This is visible only for filters which don't go through
    `metricsql`: `/tags/findSeries`, `/tags/autoComplete/*`, `seriesByTag()` and `vmselect` RPC. Go returns no error there either.
  - Factoring of common prefixes needs no stack per level now; the tests run with 1 MB instead of the 2 MB of connection threads.
  - Known difference: for a pattern with nested common prefixes which is both too deep and too large, Go reports "expression too large", and we
    report "expression nests too deeply". Both reject it.
  - Known difference: functions with a regexp argument (`label_replace`, `label_match`, Graphite `grep`, relabeling) reject regexps whose compiled form exceeds
    10 MB in the `regex` crate, such as `\pL{1000}`, which Go accepts. Label filters accept them.
  - Known differences found by a later review (by reading; all concern unusual patterns): the same functions reject repeated or numeric group
    names, repeated flags and surrogates, since the `regex` crate does. `check_limits` always computes the size, while Go does so only for
    patterns with many nodes, so `(?:P){1000}b` with a literal P of 3400 letters is rejected here only. A pattern with a syntax error before invalid UTF-8
    is rejected with the UTF-8 error.
  - The limits on threads (`pids.max` of cgroup v1 and v2, `ulimit -u`) have tests, also with a server under a lowered limit.
- 2026-12-27: First 3-day round (superseded by the last entry) on agent-2.home, TSBS cpu-only, 4000 hosts, 3 days (1.0368G samples), 3 alternating runs per side
  (`result-final3d-*.json`; Rust at 10636ff), medians Go -> Rust: load CPU 2077 -> 357 s, query CPU 852 -> 371 s, peak RSS 1177 -> 859 MB
  (anon 1153 -> 538), storage settled 433 -> 349 MB, merged 378 -> 312 MB, ingest 1.97 -> 11.6 M/s, all 11 query types faster (0.41x-0.79x). The
  ranges don't overlap for any primary metric; for the latency of single-groupby-1-1-1 they do (one Rust run at 1.54 ms).
  The later commit 579acda changes only the size check and an error text of the regexp parser; one more Rust run with it gave the same numbers
  (load CPU 359 s, query CPU 372 s, peak RSS 833 MB, storage 351/311 MB).
  - Checks at 579acda: fmt, clippy, `cargo test --workspace --release` (1528 passed, 0 failed, 0 ignored), 975/978 Go tests ported and 3 excluded,
    apptest 47/47. `compare_responses.py`: 8300 TSBS responses, 10 exports and 511 other requests equal; 6 error texts for malformed input and
    the order of series in 1 response differ.
  - The official Go binary reads the Rust data dir of the 3-day run: 1036800000 samples, and equal exports of 4 hosts.
  - Crash loss, 40 trials of kill -9 per side: mean 8.84 s (Go) and 8.89 s (Rust), max 11.5 and 12.8 s, no holes.
    The longer tail isn't weaker durability. Both use the same flush timers (2 s and 5 s), whose worst case is about 14 s; the test always starts
    at the same phase of these timers. The builds before and after the audit fixes have the same tail (12.8 s). With a pause of 2.5 s after the first
    write, 15 trials per side: median 13.5 s (Go) and 9.8 s (Rust), max 13.8 s for both.
  - OPEN: the full security review wasn't completed. Only single fixes were reviewed. Don't expose the server to untrusted clients before that.
- 2026-12-27: Low findings of the final audit closed (branch fix-low): lost parts of ported tests restored, the rest listed under "Partial ports" in DESIGN.md;
  the six differing error texts for malformed input that `compare_responses.py` found are Go's now; `useHTTP2Client` keeps the proxy; results of `bench/run.py` record flags, hash and CPU, and
  `compare.py` checks them. OPEN, all low: one thread runs all periodic storage tasks, so removing a large expired partition delays the check of
  free disk space; no zstd responses; `-loggerTimezone` needs the zoneinfo of the system; the text of refused connections and the exit code for a bad
  `-loggerLevel` differ; JSON nesting depth doesn't count scalars; an overflowing 10-byte varint is accepted; the memory of the force merge
  isn't measured by the benchmark, for both sides.
  Error texts still differ for corrupt zstd bodies outside of remote write, for OTLP fields looked up by number, and for truncated gzip in native import.
- 2026-12-27: FINAL RESULTS, both sides measured again with the final code (d38a414; later commits change only docs and `bench/compare.py`), TSBS cpu-only,
  4000 hosts, 3 days, 3 alternating runs per side on agent-2.home (`result-fin-*.json`). Medians Go -> Rust: load CPU 2089 -> 357 s, query CPU 882 -> 374 s,
  peak RSS 1133 -> 890 MB, peak anon 1110 -> 547 MB, storage settled 436 -> 362 MB, merged 377 -> 313 MB, ingest 1.96 -> 11.5 M/s. The ranges of these
  don't overlap. Mean latency is lower for 10 of 11 query types (0.42x-0.75x).
  - Exception: single-groupby-1-1-1 had a mean of 0.75 ms (Go, 0.67..0.80) and 0.82 ms (Rust, 0.43..1.12). It is the first batch after the load and takes
    0.2-0.3 s, so a few slow queries decide the mean; the median query was faster in all Rust runs. Repeated 8 more times with the final
    build and the 3-day load; with the rule set before, the median of all 11 runs of this build is 0.75 ms (0.43..1.12), against 0.81 ms (0.67..0.94) for
    6 Go runs. So this query type is level with Go, not faster. After a load of 1 day Rust is faster (0.31..0.33 ms, Go 0.42..0.51 ms, 8 runs each).
    The cause of the slow starts after the 3-day load wasn't found.
  - Not explained: the robustness audit saw one crash loss of 18.5 s with Rust under heavy load on a busy host (Go max 13.1 s there). All
    trials of `crash_loss.py` stayed within the 14 s which the flush timers allow.
  - Checks at d38a414: fmt, clippy, 1530 tests passed, 0 failed, 0 ignored; 975/978 Go tests ported, 3 excluded; apptest 47/47;
    `compare_responses.py` equal except for the order of series in 1 response; Go reads the Rust data dir (1036800000 samples, equal exports);
    crash loss max 11.5 s (Go) and 10.7 s (Rust), no holes.
- 2026-12-27: DECISIONS OF THE USER. (1) Scope: the whole release, so also vmagent, vmalert, vmauth, vmctl, vmbackup/vmrestore and the cluster version
  (vminsert, vmselect, vmstorage). (2) Close the test gaps where possible: the 3 exclusions, the partial ports and the 10x time limits. (3) Run
  /security-review and fix its findings. The results above are for the single-node server only.
- 2026-12-27: SECURITY REVIEW by reading, in the format of /security-review (no crashes, no denial of service). The changes since 06a0cfc, vm-app-select, vm-app-storage,
  vm-graphite and vm-promql: nothing found. Entry points and scraping: two MEDIUM findings, which Go has too:
  (20) DONE: credentials in URLs inside of query values (`params: {target: [https://user:pass@host]}`, `__param_target`) were shown on /targets, /api/v1/targets, /config and
  in logs. `vm_runtime::redact::query_value` masks them, also percent-encoded and nested. Values encoded more than 6 levels deep are hidden as a whole.
  `user:pass@host` without a scheme stays visible in a query value, since it can't be told from `image:tag@digest` and the like.
  Known over-masking: in a value holding `http://h/?u=http://h2:9090&mail=a@b`, everything between the nested `://` and the `@` is hidden, since a password may hold `&`.
  (21) DONE: `Proxy-Authorization` and `proxy_headers` were sent to the destination through CONNECT tunnels and SOCKS5 proxies. `Transport` adds them now
  (`proxy_auth`), only to what the proxy itself reads, see README. A `Proxy-Authorization` from `headers` still goes to the destination.
  Proxy and destination have separate TLS settings (discovery uses `tls_config` for a proxy without a `proxy_tls_config`), the request keeps the host of the destination, and a changed password in `proxy_url` restarts the scraper.
  Documented in README: the APIs which ignore `extra_label` and `extra_filters[]`, and `-vmselectAddr` without authentication, both as in Go. Of the Graphite tags
  API only /tags and /tags/<tag_name> ignore the filters, and of the status pages all but /api/v1/status/tsdb.
  NOT REVIEWED: remote crashes, which abort the process.
  Found by the last reviewer:
  (22) DONE: the OpenTSDB HTTP server took the last of several `Content-Length` headers and ignored unknown `Transfer-Encoding` values. It shares the strict rules of
  `vm_http` now (`BodyFraming`), and closes the connection. As in Go, `Transfer-Encoding` is ignored for HTTP/1.0. Unlike in Go, folded headers are rejected, as by
  `vm_http`. Chunks are parsed with the strict checks of `vm_http` too (`ChunkSizes`, `trailers_len`).
  (23) DONE: names in `parts.json` which aren't a single path component, such as absolute ones, are a fatal error now.
  (24) DONE: different OR groups of tag filters could have the same key in the in-memory cache of metric ids, if a tag name starts with a byte 0..2. The key has the
  number of filters per group now.
- 2026-12-27: Test gaps closed (branch of wave 6):
  - No exclusions remain, 978/978 Go tests of the finished scope are ported. The two tests of builds without cgo pass with Go's numbers unchanged, so
    the reason for excluding them was wrong. `TestPutBigWriteRequestContext` tests the pool of request bodies instead, see "Partial ports" in DESIGN.md.
  - Tests with time limits use Go's values, without the factor of 10. The 1 s limit of concurrent searches starts again for every result, as in Go.
  - `tools/test_manifest.py` covers both source trees and the rest of the release: 269 tests of the tools and their libraries and 386 cluster
    tests are `todo`; 561 cluster tests have the same source and test the same code as in the single tree. Of the 386, 101 differ
    from the single tree, 22 exist only in the cluster tree, and 263 are equal but test code that differs.
  - `tools/apptest.sh` also runs `TestLegacy*Single*` and takes other binaries of the tools. With `vm-rust-a8889a1`: 51/51 pass, and 10 more runs
    of the 4 legacy tests passed. The port needed no fix. The Go release passes the same 4 tests.
- 2026-12-27: Waves 8a (vmauth), 8b (vmagent), 8c (vmalert, vmalert-tool) and 8d (vmbackup, vmrestore) MERGED with the security fixes (branch integrate-tools). Found while merging:
  - vmauth could give the answer to one client to another one: data which a TLS backend sent after a response was taken for the next response. Such
    connections, and those after a 101 response, aren't reused now. `Content-Length` is dropped from chunked responses, as in Go.
  - `Referer` in the access log and the dumps of vmauth, and URLs in the `params` of vmalert's groups, are masked like other URLs.
  - One function hides flags of linked code (`flagutil::exclude_flags`), and one hides metrics (`metrics::exclude_metrics`). `tools/compare_help.py` checks
    the release build and `-help` of all the programs.
  - DECISION confirmed: the secrets rule wins over the three expected texts of `TestRequestHandler`, see DESIGN.md.
  - HEAP PROFILES: `/debug/pprof/heap` works in all the programs with an HTTP server (not vmctl), see README. jemalloc can enable profiling only at startup, so it is on
    but inactive until the first request. Measured with TSBS cpu-only, 4000 hosts, 1 day, in pairs of runs, one after the other, since agent-2.home was busy (load
    average 13 to 180). Mean difference and its standard error:

    | Compared | Pairs | Load CPU | Query CPU | Peak RSS | Peak anon | Ingestion rate |
    |---|---|---|---|---|---|---|
    | enabled but inactive, against a build without profiling | 14 | -2.2 ± 0.7 % | +1.2 ± 2.3 % | +0.3 ± 1.6 % | -1.0 ± 1.0 % | +0.9 ± 1.7 % |
    | enabled but inactive, against `prof:false` with the same binary | 28 | -0.2 ± 0.6 % | | -2.1 ± 0.9 % | -1.8 ± 0.8 % | -1.2 ± 1.6 % |
    | active, against a build without profiling | 4 | -1.2 ± 1.8 % | -0.4 ± 1.8 % | -1.1 ± 2.1 % | -2.9 ± 2.7 % | -1.2 ± 2.8 % |

    So there is no measurable cost; an effect below about 1.5 % for load CPU and 3 % for the ingestion rate wouldn't be seen here. The lower load CPU of the first row fits the
    3 % which code placement alone can make. In 10 pairs the same build with `prof:false` had 4 % more peak RSS than the one without profiling, but
    it doesn't do more work than with `prof:true`, so this is taken for noise. The first and last rows were built from 7bb37bd with
    `MALLOC_CONF`, 18 pairs of the second one from c11f56f, the shipped configuration. The 3-day benchmark wasn't repeated.
  - Found by a second review, of the fixes and of the merged client, and fixed: after a timeout on a reused connection the request was sent again on every idle connection, so one
    slow query through vmauth could run many times. An upload over TLS hung if the server responded early with a head of more than 4 KB.
  - OPEN: `Request::cancel`, `Request::context` and the `Context` of vm-backup are three ways to cancel requests. vmbackup and vmrestore lack the five `vm_cache_*` metrics of Go's regexp cache.
    The cloud storages weren't tested with real accounts.
  - vmctl (wave 8e) is merged as well. It has a version now, so `--version` works, which its tests skipped. All the tools are required in the manifest.
    No exclusions: `TestPopulateTimeTplString` tests a helper which nothing in the release calls, so its port is in crates/victoria-metrics/tests/time_template.rs.
  - The apptest `TestClusterTenantsToTenantsVmctlNativeProtocol` fails with Go's vmctl, too, if the official cluster binaries are used: the test calls the
    forced flush of vmstorage right after vmctl has ended, and waits only 2 s for the data. The likely cause is that vminsert still holds a part of the rows then.
    With a pause of 1 s after vmctl it passes 3 of 3 times with both the Go and the Rust vmctl, and fails 3 of 3 times with each of them without it.
  - Checks at the merge of vmctl: fmt, clippy, `cargo test --workspace --release` (2046 passed, 0 failed, 0 ignored), `test_manifest.py check` (single tree: 1246 of 1247 ported, 1 excluded; cluster: 385 todo).
    apptest with all the Rust tools: 59 of 60 pass (`TestSingle*`, `TestLegacy*Single*`, and the cluster tests of vmagent, vmctl and the backups with the official
    cluster binaries); the other one is the test above. `compare_responses.py`: equal except for the order of series in 1 response.
    `compare_vmagent.py`: 1230 checks equal, 0 differ. `compare_vmctl.py`: 66 equal. `compare_help.py`: all equal.
- 2026-12-28: SECURITY REVIEW of the tools by reading (no crashes, no denial of service): vmauth with lib/jwt, including the ES512 verification written here, and tenants in
  storage: nothing found above LOW. vmagent, vmalert, vmalert-tool, vmctl, vmbackup, vmrestore and the changes of the HTTP client: one MEDIUM finding, fixed:
  (25) DONE: the values of `-*.oauth2.endpointParams` were shown on /flags, in /metrics and in logs, as in Go.
  Also fixed: requests with control characters in header values (e.g. from JWT claims) aren't sent, as in Go, and vmctl refuses malformed tenants from the source.
  Not read in full: vmalert-tool, vm-logsql, vm-gotemplate, the YAML types of vmalert, the chunk decoders of vmctl.
- 2026-12-28: SLOW FIRST BATCH EXPLAINED: disk reads, caused by the benchmark host, no change of the code. `load.influx` for 3 days is 36 GB and the host has 31 GB, so
  reading it during the load evicts about a third of the new part files from the page cache (66% resident at the median of 10 runs, 51..80%). The first batch, single-groupby-1-1-1, then
  makes 420-860 small reads from the disk, and the NVMe serves them in 0.08 to 1.0 ms each, depending on the run. The 12 GB for 1 day fit, so nothing is read there.
  - 3 days, vm-rust-290c16b, 10 runs each, alternating, mean latency: 0.82 ms (0.46..1.19) as is; 0.40 ms (0.38..0.45) if the data dir is read into the page cache before the batch.
    The mean follows the time per read (correlation 0.97). Evicting the files after a load of 1 day gives 0.42..1.17 ms (13 runs) instead of 0.32..0.35 ms (5 runs).
  - Go reads too: 0.62..0.69 ms, 1600-1900 reads (3 runs, 1 day, evicted).
  - Ruled out during the batch, 20 runs: merges, major faults, direct reclaim, compaction, page migration, huge pages (all zero), work of background threads (2-4 ms of CPU).
  - So this query type measures the disk after the 3-day load. OPEN: why the disk is slower in some runs.
- 2026-12-27: Waves 9b and 9c ported on three branches: `vmstorage` with the RPC (vm-rpc), `vminsert`, and `vmselect` (vm-promql-cluster, vm-graphite-cluster).
- 2026-12-28: Waves 9b and 9c merged and verified in a fresh context. All the checks used the release binaries of the merged branch and the official ones on agent-2.home.
  - Fixed: the branches of vminsert and vmselect had both added the token to the error for an invalid tenant, so it was shown twice, and errors of `__tenant_id__` in the
    single-node server got the text of the cluster version. `TestUpdateCurrHourMetricIDs` used one tenant where Go's cluster version has several.
  - `tools/test_manifest.py` checks the cluster tree by package now: 947/947 cluster and 978/978 single-node tests ported, 0 excluded, 0 ignored. The other 269 tests are those of
    the tools (`todo`). `cargo test --workspace` (dev profile): 2256 passed. The tests weren't run with the release profile.
  - `tools/mixed_cluster.py`: all 12 combinations of Go and Rust for vminsert, vmselect and vmstorage (Go, Rust or both kinds of nodes) and 6 clusters with two levels, each with
    replication 2, 3 storage nodes, `kill -9` of a node during ingestion, its return, deletes and a restart: every tenant has exactly the samples sent for it, 26784 responses
    equal. 4 combinations with v1.157.0 are equal, too.
  - Go's cluster apptests: 57 of 58 pass. TestClusterTenantsToTenantsVmctlNativeProtocol fails with official binaries only, too, see docs/API.md.
  - `cluster_compat.py`, `vminsert_compat.py`, `vmselect_compat.py`: no differences. Authentication, auth keys and limits: 197 responses equal, except for times; no secret in logs, metrics or responses.
    A paused storage node gives the same responses after about the same time as with Go. With a slow storage node rows are re-routed, and none is lost.
  - A proxy between the programs changed about 4300 pieces of the RPC traffic, 5 runs on all the connections of a two-level cluster: no panic, the data was served afterwards.
  - Single-node server: `compare_responses.py` as before (the order of series in 1 response differs), apptest 51/51.
    TSBS, 4000 hosts, 1 day, medians of 3 alternating runs against main before the merge (4c04290):
    load CPU 116.0 -> 117.0 s (+0.9%), query CPU 358.6 -> 361.5 s (+0.8%), peak RSS 596 -> 603 MB, equal latencies and storage. The ranges of the CPU times don't overlap,
    but the differences are within what the placement of the code changes (up to 3%, see PLAN-FULL-RELEASE.md): of the 1975 functions of the storage, the query engine and the
    insert handlers, 1865 have the same size as before, and the bigger ones aren't in the hot path of queries. `RowsInserter::add_samples` grew by 3.6%.
  - Left for wave 10 and done there, see below: the benchmarks of the cluster, the repeated 3-day benchmark, the security review of the new code.
    `THIRD_PARTY_LICENSES.txt` needs no change, since the cluster programs link no other third-party crates than the single-node server.
- 2026-12-28: Cluster programs merged with main (all the tools). Production code of the checks: 972e509.
  - Contradictions which merged without a textual conflict, all fixed: vmagent got the cluster version's texts for invalid tokens; vmselect named the tenant in errors where Go
    prints 0:0 (`SearchQuery::new` fills the ids since the review of the storage); the native block decoder and the response to Firehose existed twice.
  - The manifest tool names the crates of every ported Go package (`CRATES`) and counts a Rust test once per tree. This showed that the test of vmselect's netstorage was found only
    through the one of vminsert. `check --complete` passes: 1247/1247 single, 947/947 cluster, 0 excluded, 0 ignored.
  - `cargo test --workspace --release`: 2678 passed, 0 failed, 0 ignored. New: `registerMetricNames` through vmselect, with two storage nodes and tenants.
  - `RowsInserter::add_samples`: 2878 instructions before the tenants (d38a414), 2941 at ae6711b, 3063 now. The loop over known series has 151, 151 and 150, and the other loops differ by
    at most 2. The rest are slow paths which the compiler inlines now (cardinality limiter, `Once`, locks), so there was nothing to remove. This is from the machine code, not measured.
  - agent-2.home, release builds: `compare_help.py` equal for all 11 programs; `cluster_compat.py` 689, `vmselect_compat.py` 5312 and `mixed_cluster.py` 26784 responses,
    `vminsert_compat.py` 14 scenarios, `compare_vmctl.py`: no differences. `compare_responses.py`: the order of series in 1 response differs, as before. Names, labels and metadata on
    `/metrics` of the cluster programs equal Go's, heap profiles work and need `-pprofAuthKey`.
  - `compare_vmagent.py`: 1229 equal, 1 differs: 1s aggregates of the program which is started second. Go against Go shows it in 5 of 12 runs, Rust in 3 of 12.
  - apptest with Rust programs only: 51/51 single, 57/58 cluster. `TestClusterTenantsToTenantsVmctlNativeProtocol` fails always, `TestMixedGraphiteQueries` sometimes (1 of 5 runs of the suite),
    and both do so equally often with only official programs. The latter flushes a single node without waiting for the data sent over TCP.
  - The security review and the benchmarks of the merged state follow below.
- 2026-12-28: SECURITY REVIEW of the cluster programs by reading (no crashes, no denial of service): no finding of MEDIUM or above, and no path between tenants outside of the
  multitenant mode. Three properties inherited from Go are in README. Not reviewed again: the code shared with the single-node server, and the JavaScript of vmui.
- 2026-12-28: Results of the whole release at c309823 (superseded by the last entry), TSBS cpu-only, 4000 hosts, 3 days, 3 alternating runs per side
  on agent-2.home, results `f2-*` (single-node) and `f2c-*` (cluster) in `~/esmetrics-ref/work`. Medians Go -> Rust. All 12 runs stored 1036800000 samples and settled.

  | | Single-node | Cluster |
  |---|---|---|
  | CPU load, s | 2101 -> 360.5 | 2521 -> 1439 |
  | CPU queries, s | 849.2 -> 375.9 | 1049 -> 463.5 |
  | Peak RSS, MB | 1142 -> 850 | 2867 -> 1838 |
  | Peak anonymous RSS, MB | 1125 -> 530 | 1803 -> 890.3 |
  | Storage settled, with / without cache, MB | 441.9 -> 347.5 / 415.7 -> 326.1 | 458.4 -> 353.5 / 444.1 -> 339.3 |
  | Storage merged, with / without cache, MB | 377.6 -> 312.2 / 377.6 -> 311.9 | 392.9 -> 329 / 378.6 -> 314.7 |
  | Ingest, M samples/s | 1.945 -> 11.42 | 1.643 -> 2.512 |
  | Mean latency of the 11 query types | 0.43x-0.75x | 0.43x-0.99x |

  The ranges of the runs overlap only for `single-groupby-1-8-1` in the cluster (Go 1.83-2.1 ms, Rust 1.86-1.89 ms), which is therefore level.
  - Guard rail for the cluster: `tools/compare_cluster_tsbs.py`, 4000 hosts, 1 day (345600000 rows on both sides): all 8300 TSBS query responses and 10 exports equal Go's byte for byte, all with
    status 200, complete and not empty. The same with 100 hosts. It wasn't done with the 3 days of data.
  - The load averages at the start (Go up to 8.2, Rust up to 4.2) come from the run before. `f2-go-1` started on an idle host and gave the same numbers as the other Go runs. No cluster run started idle.
- 2026-12-28: ALL OF GO'S INTEGRATION TESTS PASS with Rust programs (4fd64cc), 58/58 cluster and 51/51 single: 20 and 3 runs in a row.
  - `TestClusterTenantsToTenantsVmctlNativeProtocol` and `TestMixedGraphiteQueries` flush the storage before the data has arrived, and the empty result stays cached for 10 s. The former still fails
    always with official programs. Here vminsert answers a native import after the storage nodes have the rows, and `/internal/force_flush` waits up to 200 ms for received data (`vm_protocol::pending`).
    Both passed 40 of 40 extra runs. The changes were reviewed in a fresh context; its five findings are fixed.
  - `TestClusterBackupRestore` and `TestLegacy132ClusterBackupRestore` fail now and then when they run in parallel, since both start vmbackup on port 8420. In 30 parallel runs of these two
    tests, 26 failed with official programs and 17 with Rust ones, all with "address already in use". `tools/apptest.sh` runs the tests of backups one after the other, and removes the data which failed tests leave behind.
  - The append cases of `TestAppendPartsToMerge` are ported. 4 partial ports remain in DESIGN.md: they check values or functions which don't exist in Rust.
  - Checks at 4fd64cc: 2679 Rust tests passed, 0 failed, 0 ignored; manifest complete; `cluster_compat`, `vminsert_compat`, `vmselect_compat`, `mixed_cluster`: no differences;
    `compare_responses`, `compare_vmctl`, `compare_help` and `compare_vmagent` (the known timing difference in 1 of 1230 checks) as before; `compare_cluster_tsbs` equal with 100 hosts (4000 hosts were compared at c309823).
- 2026-12-28: FINAL RESULTS (binaries built from 4fd64cc; later commits change only docs and `tools/apptest.sh`), TSBS cpu-only, 4000 hosts, 3 days, 3 alternating runs per side on agent-2.home,
  results `f3-*` (single-node) and `f3c-*` (cluster) in `~/esmetrics-ref/work`. Medians Go -> Rust. All 12 runs stored 1036800000 samples and settled.

  | | Single-node | Cluster |
  |---|---|---|
  | CPU load, s | 2087 -> 355.2 | 2526 -> 1438 |
  | CPU queries, s | 886.7 -> 373.9 | 1026 -> 464.9 |
  | Peak RSS, MB | 1149 -> 888.3 | 2920 -> 1843 |
  | Peak anonymous RSS, MB | 1121 -> 530.6 | 1779 -> 902.6 |
  | Storage settled, with / without cache, MB | 427.1 -> 362.3 / 401.1 -> 341.3 | 454.4 -> 358.9 / 440.1 -> 344.6 |
  | Storage merged, with / without cache, MB | 378 -> 312 / 378 -> 311.7 | 393 -> 328.4 / 378.7 -> 314.1 |
  | Ingest, M samples/s | 1.963 -> 11.53 | 1.641 -> 2.506 |
  | Mean latency of the 11 query types | 0.42x-0.73x | 0.45x-1.00x |

  The ranges of the primary metrics never overlap. `single-groupby-1-8-1` in the cluster is level (1.86 ms on both sides, Go 1.81-2.05, Rust 1.85-1.87); `compare.py` marks it as worse, since the
  medians are equal to 3 digits. The load averages at the start come from the run before; only `f3-go-1` started on an idle host.
- 2026-12-29: WORKFLOW FOR UPGRADES to new releases, see [UPGRADING.md](UPGRADING.md): `tools/upstream.py`, `tools/gates.sh`, `tools/upgrade.sh` and the skill `/upgrade-upstream`. The ported version is in the file `UPSTREAM`,
  and the Go side is in `~/esmetrics-ref/<version>` now. The old directories `~/esmetrics-ref/{VictoriaMetrics,VictoriaMetrics-cluster,ext,apptest-copy*}` aren't used any more.
  - Checked against history: started from v1.158.0, `begin v1.159.0` lists 115 items for 1339 changed files, and leaves exactly the files of the real port of v1.159.0 (versions, list of tests, web interface).
  - Rehearsal without supervision on agent-2.home, with upstream's `master` after v1.159.0 (one functional commit, `merge_latest_label`) as v1.159.99: ready after 2 rounds and 5.5 hours, with benchmarks. In round 1 the gates of the
    driver failed because of a race in a test of vmselect which had been there before (44 of 1059 runs under load); round 2 fixed it. The port is part of `master` now, see below.
  - Not checked: a start by cron itself, `--auto` with a real release, and a port against the archives of a new release (the rehearsal built Go's programs from the sources).
- 2026-12-29: THIS REPOSITORY MIRRORS UPSTREAM, decided by the user: `master` (called `main` before) is the port of the upstream branches `master` and `cluster`, and the tags are ports of the upstream tags,
  starting with v1.159.0. See [UPGRADING.md](UPGRADING.md). `next` and `accept` were checked with a simulated history: releases in a row, a tag which appears after `master` passed it, a point release, and a tag without files.
- 2026-12-29: `master` is at v1.159.0-12-gdc941f10, the head of upstream on this day. The 12 commits have one change of the programs. It was ported without supervision in the rehearsal above, and the code is the same.
  - Ported: `merge_latest_label` of `/api/v1/query` and `/api/v1/query_range` for both trees (series with this label, an integer revision, replace the samples of the series without it in their
    time range), with its key in the rollup result cache (now version 12), and three changed flag descriptions. Left out: `series_update_timing_test.go`, only a benchmark.
  - Known difference: if a storage node is down and another one has a series with an invalid revision, a query which denies partial responses fails with 503 on both sides, but the text can name the other of the
    two errors: with one busy core the port named the revision in 117 of 400 requests, Go in 0 of 500; on an idle machine both named the node in all 500. So `vmselect_compat.py` compares the error of the
    revision while all the nodes are up.
  - TSBS cpu-only, 4000 hosts, 1 day, 3 alternating runs per side in the rehearsal, results `u99-*` and `u99c-*` in `~/esmetrics-ref/work`. Medians Go -> Rust, single-node: CPU load 666.2 -> 116.1 s, CPU queries
    800.2 -> 359.8 s, peak RSS 1092 -> 591.4 MB, merged storage 129.1 -> 105.2 MB, query latency 0.45x-0.87x. Cluster: 824 -> 465.4 s, 970.7 -> 458.4 s, 2712 -> 1424 MB, 142.8 -> 120.3 MB,
    0.46x-1.00x (`single-groupby-1-1-1` is level). Queries with `merge_latest_label` weren't measured.
  - Gates: all but `fmt` passed at 9a91a65 (`vmagent` in the second run, the known difference in time). The longer version broke the formatting of 5 lines, which `begin` formats now. After this, the gates which only need
    this repository and `-help` were run again; the programs are the same.
- 2026-12-29: NATIVE WINDOWS BUILD, which beats the official windows-amd64 v1.159.0 binaries. All 11 programs build with MSVC, see "Windows" in README and "Operating systems" in DESIGN. The definitions of the benchmark
  in `bench/README.md` were written before the first Rust numbers. Host: windows-1.home (Windows Server 2025, i7-7700, 32 GB, NVMe), Defender on, power scheme "Balanced".
  - RESULTS, programs built from 66e0ce9: TSBS cpu-only, 4000 hosts, 3 days, 3 alternating runs per side, results `wf-*` and `wfc-*` in `%USERPROFILE%\esmetrics-ref\work` there. Medians Go -> Rust.
    All 12 runs stored 1036800000 samples and settled.

    | | Single-node | Cluster |
    |---|---|---|
    | CPU load, s | 2093 -> 397.8 | 2829 -> 1640 |
    | CPU queries, s | 966.6 -> 406.5 | 1224 -> 521.7 |
    | Peak working set, MB | 1149 -> 1045 | 3114 -> 2343 |
    | Peak private working set, MB | 1098 -> 725.4 | 1945 -> 1458 |
    | Peak commit, MB | 1157 -> 998.5 | 2763 -> 2474 |
    | Storage settled, with / without cache, MB | 437.5 -> 349.6 / 412.2 -> 328.5 | 432.4 -> 360.5 / 418.9 -> 346.2 |
    | Storage merged, with / without cache, MB | 379.7 -> 312.2 / 379.7 -> 311.9 | 389.4 -> 328.3 / 375.9 -> 314 |
    | Ingest, M samples/s | 1.961 -> 10.44 | 1.461 -> 2.42 |
    | Mean latency of the 11 query types | 0.42x-0.88x | 0.42x-1.00x |

    The ranges of the primary metrics never overlap. The mean of `single-groupby-1-1-1` in the cluster is level (Go 1.10-1.16 ms, Rust 0.73-1.30), while its median is 0.95 -> 0.56 ms. It is the first batch after the
    load, and a stall of up to 170 ms raises the mean. It follows the position of the run and not the program: Rust always ran second here, and with the order swapped (2 more runs per side, `ws-*`) Go had the longer
    stalls (98-137 ms against 42-74 ms) and means of 1.32-1.46 ms against 0.81-0.92 ms. The medians of all 5 runs are 1.16 -> 0.92 ms.
  - `cargo test --workspace` on Windows: 2683 passed, 0 failed at 188aadf. With the later fixes 2685 passed, and `background_flush` ran into its limit of 60 s while Defender scanned the files of the other tests
    (it passed 40 of 40 times alone); with a higher limit all the tests of the storage crates passed. Linux: 2700 passed, 0 failed. Tests which need Unix (limits of descriptors and threads, `/dev/full`, golden output of vmctl with error texts of Linux) are compiled only there.
  - Against Go built from the ported commit, on Windows: `compare_responses.py` 8300 TSBS responses and 10 exports equal, the order of series differs in 2 to 5 of the other responses, and in 6 with Go against Go; `compare_cluster_tsbs.py` equal;
    `mixed_cluster.py` 26784 responses equal, with a killed node; `compare_vmagent.py` 1229 of 1230 equal, the other one is the known difference in time; `-help` equal. Data directories and backups were exchanged
    both ways, also after a kill of the server, except that `vmrestore` of the official v1.159.0 release can't restore there at all ("Access is denied" when it syncs `parts.json`).
  - Found on the way: vmstorage started a thread per request of vmselect in order to notice cancellations. One thread watches all the connections now, which made the shortest queries of a cluster 0.67x-0.74x on Windows and
    0.68x-0.82x on Linux.
  - Linux is as before: all 24 gates passed at 66e0ce9 (later commits change only docs and `tools/windows.sh`). TSBS, 1 day, master at d6065c6 against the branch: CPU, memory and storage 0.99x-1.01x single-node (7 pairs), 0.97x-1.01x
    cluster (3 pairs).
  - The branch was reviewed in four areas in fresh contexts; 18 findings are fixed. The commit with the fixes was reviewed, too: three edge cases of paths, at the root of a network share and for drive-relative patterns, fixed after 66e0ce9. One was wrong for this version of Windows: deleting a snapshot whose files the server has mapped works, with Go and with the port. Older versions weren't tried.
  - The crate of jemalloc (0.8) fails to build for MSVC, so the allocator is mimalloc there. Other settings and versions of it weren't compared.
  - Not tested: other versions of Windows, arm64, running as a service, network shares, `crash_loss.py` and `orphan_samples.py` on Windows, vmctl and the cloud storages against Go there, Go's integration tests (they stop programs with Unix signals).
- 2026-12-30: PREPARED FOR GITHUB. The README has the layout and logo of the former public repository, which this one replaces.
  - `.github/workflows`: `ci.yml` (format, clippy and tests on Linux and Windows), `release.yml` (programs for a tag), `codeql.yml`. The steps were run in a container of Ubuntu 24.04 with 4 CPUs (2700 tests
    passed) and on Windows (2686 passed), not on GitHub yet. `.gitattributes` keeps the line endings, since Git on Windows would otherwise change 1870 files, among them embedded ones.
  - The licenses were audited: no incompatible license, and nothing from the enterprise version was found. Missing notices were added to NOTICE, `THIRD_PARTY_LICENSES.txt` (among others mimalloc, the Rust standard library, Popper,
    vite, go-tsz, ewma, DataDog, graphite-web, icons) and to 21 translated files. Open, for a lawyer: the names and the logo of VictoriaMetrics in the programs and the web interface, and the runtime of Visual C++, which
    is linked statically.
- 2026-12-30: the tags v1.159.0 and v1.159.0-cluster were made again, decided by the user, with Windows support, the workflows and the corrected license files. They are a line beside `master`, which starts at the old
  tag (0949315) and lacks the port of the 12 later upstream commits. `docs/STATUS.md` of the tag has its checks. `upstream.py` starts point releases from such a tag.
- 2026-12-31: OWN NAMES FOR THE PROGRAMS, decided by the user, who also wants an own logo and web interface (a separate change). The programs are `esmetrics`, `esmagent`, `esmalert`, `esmalert-tool`, `esmauth`, `esbackup`, `esmctl`,
  `esinsert`, `esrestore`, `esselect` and `esstorage`, and their help, descriptions of flags, version, the logs of their start and stop, and the realm of the basic authentication say so.
  - Unchanged, since existing setups depend on it: flags with their defaults (also `victoria-metrics-data`), environment variables, metrics and labels, HTTP APIs, protocols, files, crates. The label `version` of `vm_app_version` and `app_version` of
    `vm_log_messages_total` still start with upstream's name: `buildinfo::metrics_version`, while `buildinfo::version` has ours. Also kept: "accepting vminsert conns at",
    which Go's integration tests parse, `User-Agent`, cookies and paths of the single sign-on, and the kinds of nodes in errors and traces of a cluster ("... from vmstorage nodes"), since these can be official programs.
  - The comparisons with Go are as strict as before: `compare_help.py` applies one table of names to the help of Go, and everything else must be equal. `compare_vmagent.py` and `compare_vmctl.py` use the same table.
  - Checked on Linux: format, clippy, `cargo test --workspace --release` (2701 passed, 0 failed), `compare_help.py` 20 of 20 equal, `compare_vmctl.py` 66 of 66, `compare_vmagent.py` 1244 equal in the second run (in the first one its server got one port
    twice and didn't start), `cluster_compat.py`, `vminsert_compat.py`, `vmselect_compat.py` and `mixed_cluster.py` without differences, Go's integration tests: 52 for the single node and 59 for the cluster pass. `compare_responses.py` and
    `compare_cluster_tsbs.py` (8300 TSBS queries equal in both) ran before the last corrections of names, which don't concern `esmetrics` and the cluster programs.
- 2026-12-31: OWN LOGO AND WEB INTERFACE, decided by the user. "EsMetrics UI" at `/esmui/` is upstream's vmui with `tools/esmui/rebrand.patch`, built by `tools/build_esmui.sh`; `/vmui/` and `/graph/` still work. The pages, icons and
  headings of the programs have our names and logo. An unpatched build equals upstream's prebuilt files, byte for byte.
  - New gates: `own-names` fails if upstream's names or logo come back in the pages, as the comparisons accept both there; `web-interface` builds the interface again and fails if the files differ, for which it needs Docker and the npm registry.
  - Reviewed in a fresh context. Fixed: requests to the address of another server use `/vmui/`, and the checks of links and of versions in `release.yml` were too weak. README has what to check in configs when coming from VictoriaMetrics.
  - Checked: all 26 gates pass on Linux against the official programs of this version. Windows was checked with the same change on the line of the tag v1.159.0 only (clippy, 2678 tests). No benchmarks were run.
- 2026-12-31: PUBLISHED at https://github.com/softalink/esmetrics, decided by the user. The repository is managed on the user's computer and on GitHub only: agent-2.home and windows-1.home are machines for tests, not remotes any more.
  - Before that, two expired tokens of a real person, which upstream has in `lib/jwt/jwt_test.go`, were replaced by made-up ones in the whole history (`crates/vm-auth-lib/src/jwt/tests.rs`), since GitHub refuses them. Keep ours when
    porting changes of that test. The hashes in this file are the new ones.
  - `/-/healthy` and `/-/ready` say "EsMetrics is Healthy." and "EsMetrics is Ready.", decided by the user.
  - Checked: 17 gates on Linux, all but those of file formats, `web-interface`, `vmctl`, `responses-cluster` and `mixed-cluster`, which this doesn't concern; `vmagent` passed in the second run. CI and CodeQL pass on
    GitHub for the commit before the change of the two texts (tests: 2702 passed on Linux, 2688 on Windows). CodeQL reports 70 findings, mostly made-up credentials in tests; no real problem was found in them.
- 2026-12-31: OWN NAMES FOR CRATES, MODULES AND TOOLS, decided by the user: `vm-storage` is `esm-storage`, `vmauth` is `esmauth`, see *Names* in `docs/UPGRADING.md`. Entries above have the old names. All the texts in the code are the same as before,
  except for paths in tests, so metrics, flags, APIs, protocols and files didn't change.
  - `tools/upgrade.sh` can run in this repository while builds and tests run on another host, see `tools/on_test_host.sh`. Rehearsed from v1.159.0 to this version with a stand-in for Claude: start, gates and accepting work.
  - CodeQL doesn't scan tests any more, and its workflow fails while an alert is open. The workflow for SonarQube Cloud is there, but off until the project exists.
  - Checked: all 26 gates pass on Linux, clippy and 2686 tests on Windows.
- 2027-01-01: SONARQUBE CLOUD scans every push to `master`, decided by the user. Of 41 findings in the first scan, 39 were no problem and are listed with the reasons in `sonar-project.properties`; the test key of upstream moved to `testdata`, which isn't
  scanned, and `tools/on_test_host.sh` uses SHA-256.
  - The review found a problem which SonarQube didn't: other users of the host could open the temporary files of big queries (`tmp_blocks_file.rs`) for a moment. Now only the owner can, as in Go. v1.159.0 was rebuilt with this on the same day, decided by the user: its tags moved from 3ad20b64 to 64343281.
  - Checked: 12 gates on Linux (`open-items`, `version`, `own-names`, `fmt`, `clippy`, `build`, `unit-tests`, `manifest`, `licenses`, `responses-cluster`, `esselect`, `apptest-cluster`) and clippy on Windows. The others don't concern this.
- 2027-01-01: UPGRADES WITHOUT SUPERVISION, decided by the user: cron runs `tools/upgrade.sh --auto --and-publish` every night. New checks besides the gates: clippy and tests on windows-1.home, `bench/rounds.py` on both hosts, a review by another
  session of Claude, and CI, CodeQL and SonarQube for a pull request. What passes is published without anybody looking at it, see *Automatically* in `docs/UPGRADING.md`.
  - Rehearsed with stand-ins for Claude, the hosts and GitHub: failed checks, a usage limit, lost connections, a crash while accepting, commits to `master` during a port, and a release. The parts were tried for real: the checks of a pull request,
    the Windows tests (2686 passed), and the benchmarks. No real port has run through all of it yet, since upstream had nothing new.
  - The first runs of `bench/rounds.py` (1 day, 3 runs per side, Go built from the same commits): Rust wins in every primary metric, single-node and cluster, and in every mean latency.
  - Reviewed in a fresh context: 14 findings, 13 are fixed. Left: a review which always needs more than 6 hours is repeated every night instead of once a week.
