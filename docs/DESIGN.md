# esmetrics: VictoriaMetrics v1.159.0-12-gdc941f10 single-node, ported to Rust

Go sources: `VictoriaMetrics` (tag v1.159.0-12-gdc941f10), `VictoriaMetrics-cluster` and `ext/{metricsql,metrics,fastcache}` in the directory which
`tools/upstream.py home` prints. [UPGRADING.md](UPGRADING.md) describes how to follow new releases.

## Definition of done
1. **Scope:** the binary `app/victoria-metrics` and its 155-package dependency closure, plus the external
   `metricsql` parser. This part is done. The rest of the release (vmagent, vmalert, vmauth, vmctl, vmbackup/vmrestore, the
   cluster version) follows docs/PLAN-FULL-RELEASE.md. Out of scope: vmgateway, VictoriaLogs, and the vmui frontend sources
   (they are built with a small patch, see tools/esmui/README.md).
2. **Unit tests:** `tools/test_manifest.py check` passes: every required Go test is ported or has a written exclusion (allowed only
   when the test checks a Go-specific mechanism with no Rust counterpart; there are none now). No `#[ignore]`. The whole
   release is done when `check --complete` passes, see "Test manifest".
3. **Integration tests:** Go's own `apptest` tests `TestSingle*` and `TestLegacy*Single*` pass with `tools/apptest.sh <our binary>`.
   Apps which aren't ported yet are Go builds.
4. **Benchmark:** `bench/README.md` - lower CPU, memory and storage than Go, with every guard rail met.
5. **On-disk compatibility, both ways:** Rust opens Go data dirs and Go v1.159.0-12-gdc941f10 opens Rust data dirs.

## Porting rules
- Port behaviour, not syntax. Keep Go package paths as module paths (`lib/promscrape/discovery/ec2` ->
  `esm_promscrape::discovery::ec2`), so the manifest tool can match tests. The last path component must match.
- Port every `Test*` function under the snake_case form of its name (`TestFooBar_Success` -> `foo_bar_success`),
  keeping EVERY table row and assertion. Extract big tables from the Go file with a script; never retype, sample
  or weaken them. If a ported test fails, the port is wrong: fix the port, never the expectation.
- Keep flag names, defaults, descriptions, metric names, log messages, HTTP paths, status codes, JSON shapes and
  error texts: integration tests and users depend on them.
- Blocking std threads, no async runtime. goroutine -> thread or a bounded worker pool; `sync.Pool` -> thread-local or
  `esm_util::pool`; channel -> `crossbeam-channel`; Go `defer` -> RAII.
- Errors: `anyhow::Result` with `.context()`. `logger.Panicf` -> `panicf!`, for broken invariants only.
- Secrets (passwords, tokens, authKey, TLS keys, URL userinfo, credential headers) never reach logs, error texts, HTTP responses or
  marshaled configs, even where Go leaks them. This is the one allowed deviation from Go's texts.
- Hot paths: no per-item allocation, no hashing or comparing the same bytes twice, no trait objects in inner loops.
  `unsafe` needs a `// SAFETY:` comment.
- Files under 800 lines, split by responsibility. No speculative features. Dependencies come from
  `[workspace.dependencies]`; ask before adding one.
- An agent edits only the crates it owns. If another crate needs a change, report it.
- Gate before reporting: `cargo test -p <crate>`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt`.

## Time in tests
Production code reads time only through `esm_runtime::clock`. Go `synctest` tests go into their own integration test
binary (`tests/<name>.rs`) and use `clock::FakeClock`, which is process-wide.

Time limits of concurrent Go tests are ported with `esm_testutil::with_go_timeout`, with Go's own values. It aborts the test binary,
since a deadlocked scoped thread can't be abandoned. There is no factor for slow machines. Where Go starts the
limit again for every result, a port with one limit for all the results is stricter, and may fail on a busy machine.

## Test manifest
`docs/tests/go_tests.tsv` lists the Go tests of both source trees (`single`, `cluster`) with a state and a hash of the source of the
test function; `tools/test_manifest.py` documents the format.
- `required`: the port is done. `check` exits with 1 if the Rust test is missing or ignored.
- `todo`: in scope, but not ported yet. `check` lists these tests on every run, but only `check --complete` fails on them. They stay
  `todo` even if a Rust test matches by name, until the app or library is added to `FINISHED` in the tool and `gen` is run.
- Every Rust test counts for one Go test per tree; Go tests with the same source share it. Helpers of the tests aren't compared. `CRATES` in the tool
  names the crates with the port of a Go package for each tree: only their tests count for it, and for nothing else. If a cluster test differs from
  the one in the single tree, its Rust test must be in a crate of the cluster, or in a module `cluster_tree` of a shared one.
- Cluster tests are `required` right away only if also the code of their package is the same in both trees. For `lib/storage` and
  others it differs, so passing Rust tests of the single-node code say nothing about the cluster code.
- The tests in files which are compiled for both trees run once per tree. In the crates of the cluster they use real tenants.

## Durability
A flush of rows to disk first stores all the index entries added before these rows (`PartitionIndex::flush_to_disk`), so a crash
can't leave samples without the entries for their day. Go flushes both independently. This relies on the order at ingestion:
entries go to the index first, then their ids to the caches which let other threads skip the registration, then the rows.
`bench/orphan_samples.py` checks this with `kill -9`.

## Measured baseline and levers (2026-12-26, see bench/README.md)
Go v1.159.0, cpu-only, 4000 hosts, 1 day: load CPU 666 s, query CPU 781 s, peak RSS 1078 MB, storage 166 MB
settled / 130 MB merged. `values.bin` is 82-94% of storage; `double-groupby-*` is 98% of query CPU.
- **Storage:** Go's zstd level 5 gives 2.81 bits/sample on the varint deltas; the entropy floor is 2.15. Literal-only
  frames (`ZSTD_compressSequences` with one match-less sequence, Huffman literals forced) give 2.30, compress at
  1.2 ns/sample instead of 16.4 and decompress at 0.55 instead of 1.85. Both Go decoders read them. Repetitive data
  still needs real matches, so the encoder chooses per block. The choice is an estimate of whether matching pays off, so a block
  can be slightly bigger than Go's level would make it.
  Unmerged small blocks and `timestamps.bin` (17 MB settled, 1 MB merged) are the other lever.
- **Load CPU:** GC and write barriers ~20%, raw-row sort ~10%, per-field TSID cache lookup on ~200-byte keys 14%.
  Influx rows share tags across fields: hash the tags once per row. Avoid comparison-sorting whole rows.
- **Memory:** over half of Go's heap is buffered MetricNameRaw copies and parsed tag/field arrays; raw rows are 64 B each.
- **Query CPU:** zstd 28%, varint decode ~23%, decimal->float 10%. Use literal-only frames and SIMD varint paths.

## Storage and ingest hot path (wave 2)
Go does the following for every *field* of an Influx line: copies the marshaled labels (~200 bytes), hashes them, probes
fastcache, compares the key, copies a 56-byte rawRow twice, and comparison-sorts whole rows. The port keeps the
observable behaviour (index contents, counters, limits, log messages, per-day index, cardinality limiter), but:
1. **Series lookup.** Insert handlers pass rows as (shared marshaled label prefix, metric-group suffix, timestamp, value),
   not as one owned name per sample. The TSID cache has two levels: label set -> entry holding the label bytes once,
   then metric group -> TSID with a "same position as in the previous line" guess verified by comparison. Label
   bytes are hashed and compared once per line. Keys are always compared in full; a hash match alone is never enough.
   Protocols without shared prefixes use the same API with one sample per prefix.
2. **Raw rows.** A pending row is a compact (series slot, timestamp, value) record plus a per-shard slot -> TSID table.
   Group rows by slot with a counting sort, then order only the distinct TSIDs. Timestamps within a series are sorted
   only when out of order. Keep Go's shard sizing, 2 s pending flush and 5 s data flush semantics.
3. **Buffers.** Parse request bodies in place in bounded chunks. No parsed-row arrays bigger than one chunk; pooled buffers
   have a size cap, so one large request does not raise RSS for good.
4. **Blocks.** First-level in-memory parts and merges use `esm-encoding`'s per-block choice of literal-only or matched frames.
   A merge that would only concatenate unchanged full blocks copies the bytes, as Go does.
5. **On-disk layout must stay readable by Go.** Before changing where a block's data lives (for example, sharing
   timestamps blocks that are not adjacent), check the offset validation in Go's `blockStreamReader`.
6. **Query path.** `search` -> packed blocks -> unpack -> rollup without boxing. Reuse per-worker buffers, share the decoded
   timestamps when consecutive blocks point to the same timestamps block, and bound the number of unpacked series in memory.

## Tenants in the storage
`esm-storage-cluster` compiles the files of `esm-storage` with its own `tenant.rs`, so a change of the storage always applies to both.
- `Tenant` takes no space in `esm-storage`; a compile-time check guards this. The single-node code writes it as `Tenant {}`.
- The tenant is an argument of every search. There is no default. Keys of index entries and of caches contain it, except for keys by metric
  id, since these ids are unique among all the tenants. The set of ids for the next day has only such ids, as in Go's file.
- When an item is compared with a prefix, the prefix must contain the tenant. The first byte alone also matches the entries of the next tenant.
- Shared tests get the tenant from `testutil::tenant()`, so they run with the tenant 12:34 in the cluster package. Tests which need several
  tenants are in `esm-storage-cluster/src/cluster_tests`. `HAS_TENANTS` marks the checks which Go has only in its cluster version.
- `tools/tenant_format/run.sh` compares the encodings with Go, `tools/tenant_format/exchange.py` passes data dirs between the official
  binaries and the port.
- Arguments with different tenants, such as filters of another tenant, are errors of the storage. Go uses the first tenant.
- `search_tenants` finds all the tenants of legacy indexes. Go skips such an index if the tenant 0:0 has no series there since the start of
  the time range, so other tenants are missing from its list. The port also seeks once per tenant rather than once per day.
- `get_stats_for_tenant` of the metric name stats returns the records of the tenant, but its totals (`total_records`, `current_size_bytes`,
  `max_size_bytes`) are over all the tenants, as in Go.

- App crates which serve both versions follow the same rule: `esstorage` compiles files of `esm-app-storage`, `esm-rpc` those of `esselectapi`, `esinsert` those of `esm-app-insert`. The storage is a
  renamed dependency there, so these files name it `esm_storage` in both versions. They take the tenant from the query or as an argument.
- Go tests which the cluster version skips are run there too if the code is shared (`TestGetSearchMaxMetrics`).
- `esm-promql`, `esm-graphite` and `esm-app-select` have a `product.rs` each with what differs between the versions, and `esm-promql-cluster`, `esm-graphite-cluster` and
  `vmselect` have their own one. In the single-node packages its types take no space. Shared files don't ask which version they are in; they use the items of `product.rs`.
- The key of the rollup result cache contains the tenant. The key of a multi-tenant query has another type byte, so it can't be equal to the one of a single
  tenant. It doesn't contain the tenants, but the query and the extra filters which select them.
- `vmselect` creates a `NetStorage` for every request. It has the tenant, whether partial responses are denied, and whether some data was missing. It has the
  methods of the single-node `NetStorage`, so the handlers are shared.

## Operating systems
Linux and Windows are supported, and what differs is in few places: `esm_runtime::os` (sockets, time, the host), `esm_runtime::procutil` (signals, limits), `esm_runtime::metrics::process`,
`esm_runtime::tz`, `esm_fs::fs::sys` (files), `esm_http::netutil::unix`, `esm_alloc` and `esmctl::terminal`. Each has a file per system with the same functions. Other code uses these, and `cfg!(windows)` only
for single decisions.
- Follow `*_windows.go` and the files without `linux` in their build tags, not only `*_linux.go`.
- A thread blocked on a socket is woken with `os::shutdown_fd`, and one which accepts connections with `os::shutdown_listener`. The methods of `TcpStream` don't suffice on Windows. A poll which starts after the
  shutdown isn't woken there at all, so its caller must learn of it otherwise.
- Starting a thread takes 55-77 us on Windows and 31 us on Linux, so nothing on the path of a small request may start one.
- Paths from the user may have backslashes, drives and shares. `esm_backup::filepath` and `esm_util::pathutil` handle them.
- Tests use `esm_testutil::process` and `esm_testutil::symlink` instead of `kill`, `/proc` and `std::os::unix`.

## Partial ports
These checks of ported Go tests have no Rust counterpart. Everything else of these tests is ported.

| Go test | Left out | Reason |
|---|---|---|
| `lib/storage` `TestIsSingleMetricNameFilter` | the nil filter `[]*TagFilters{nil}`; the nil and the empty slice are one case | a slice element can't be nil, and the type has a single empty value |
| `lib/storage` `TestStorageOpenClose`, `TestStorageAddRows_MaxBackfillAge` | the value `-1` of `Retention` and `MaxBackfillAge`; zero, which Go treats the same, is used | `Duration` can't be negative. The flags reject negative values in both versions (`TestDurationSetFailure`), so none reaches the storage |
| `lib/promutil` `TestLabels` | calls of `InternStrings` and of the `GetLabels`/`PutLabels` pool; `Len()` of nil labels, for which the default value is used | Go's `InternStrings` assigns to copies of the labels, so it doesn't change them, and the port has no such step. The port has no pool of `Labels`, and a value can't be nil |
| `lib/protoparser/opentelemetry/stream` `TestPutBigWriteRequestContext` | the pool of `writeRequestContext`; the pool of request bodies is tested instead, with all 9 cases | an OTLP request borrows its strings from the body, so there is no such buffer. The pool of bodies is stricter: it drops unused buffers above 1 MB (Go: 4 MB, so 2 of the cases have another result) and all buffers above 16 MB |

The secrets rule changes three expected texts of ported tests. The rest of these responses is compared as in Go.

| Go test | Text in Go | Text here |
|---|---|---|
| `app/vmauth` `TestRequestHandler`, missing route | `user foo missing route for "http://foo:secret@some-host.com/a/b"` | `foo:xxxxx@` |
| `app/vmauth` `TestRequestHandler`, `deny_paths` | `user foo is denied access to "http://foo:secret@some-host.com/..."` | `foo:xxxxx@` |
| `app/vmauth` `TestRequestHandler`, `-logInvalidAuthTokens` | `cannot authorize request with auth tokens ["http_auth:Basic Zm9v..."]` | `["http_auth:Basic xxxxx"]` |
