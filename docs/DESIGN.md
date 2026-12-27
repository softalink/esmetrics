# esmetrics: VictoriaMetrics v1.159.0 single-node, ported to Rust

Go sources: `~/esmetrics-ref/VictoriaMetrics` (tag v1.159.0), `~/esmetrics-ref/ext/{metricsql,metrics,fastcache}`.

## Definition of done
1. **Scope:** the binary `app/victoria-metrics` and its 155-package dependency closure, plus the external
   `metricsql` parser. Out of scope: vmagent, vmalert, vmauth, vmctl, vmbackup/vmrestore, vmgateway, the
   cluster version, VictoriaLogs, and the vmui frontend sources (its prebuilt static files are served as is).
2. **Unit tests:** `tools/test_manifest.py check` passes (it matches by name, and lists Go tests which share a Rust test): all 978 Go tests are ported or have a written
   exclusion (allowed only when the test checks a Go-specific mechanism with no Rust counterpart). No `#[ignore]`.
3. **Integration tests:** Go's own `apptest` `TestSingle*` tests pass with `VMSINGLE_PATH` set to our binary.
   Tests that also need out-of-scope apps use the Go builds of those apps.
4. **Benchmark:** `bench/README.md` - lower CPU, memory and storage than Go, with every guard rail met.
5. **On-disk compatibility, both ways:** Rust opens Go data dirs and Go v1.159.0 opens Rust data dirs.

## Porting rules
- Port behaviour, not syntax. Keep Go package paths as module paths (`lib/promscrape/discovery/ec2` ->
  `vm_promscrape::discovery::ec2`), so the manifest tool can match tests. The last path component must match.
- Port every `Test*` function under the snake_case form of its name (`TestFooBar_Success` -> `foo_bar_success`),
  keeping EVERY table row and assertion. Extract big tables from the Go file with a script; never retype, sample
  or weaken them. If a ported test fails, the port is wrong: fix the port, never the expectation.
- Keep flag names, defaults, descriptions, metric names, log messages, HTTP paths, status codes, JSON shapes and
  error texts: integration tests and users depend on them.
- Blocking std threads, no async runtime. goroutine -> thread or a bounded worker pool; `sync.Pool` -> thread-local or
  `vm_util::pool`; channel -> `crossbeam-channel`; Go `defer` -> RAII.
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
Production code reads time only through `vm_runtime::clock`. Go `synctest` tests go into their own integration test
binary (`tests/<name>.rs`) and use `clock::FakeClock`, which is process-wide.

Time limits of concurrent Go tests are ported with `vm_testutil::with_go_timeout`, which allows 10 times more: the tests of a
crate run in parallel here, with fewer optimizations. It aborts the test binary, since a deadlocked scoped thread can't be
abandoned. So these tests find deadlocks, but no slowdowns below that factor.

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
4. **Blocks.** First-level in-memory parts and merges use `vm-encoding`'s per-block choice of literal-only or matched frames.
   A merge that would only concatenate unchanged full blocks copies the bytes, as Go does.
5. **On-disk layout must stay readable by Go.** Before changing where a block's data lives (for example, sharing
   timestamps blocks that are not adjacent), check the offset validation in Go's `blockStreamReader`.
6. **Query path.** `search` -> packed blocks -> unpack -> rollup without boxing. Reuse per-worker buffers, share the decoded
   timestamps when consecutive blocks point to the same timestamps block, and bound the number of unpacked series in memory.

## Tenants in the storage
`vm-storage-cluster` compiles the files of `vm-storage` with its own `tenant.rs`, so a change of the storage always applies to both.
- `Tenant` takes no space in `vm-storage`; a compile-time check guards this. The single-node code writes it as `Tenant {}`.
- The tenant is an argument of every search. There is no default. Keys of index entries and of caches contain it, except for keys by metric
  id, since these ids are unique among all the tenants. The set of ids for the next day has only such ids, as in Go's file.
- When an item is compared with a prefix, the prefix must contain the tenant. The first byte alone also matches the entries of the next tenant.
- Shared tests get the tenant from `testutil::tenant()`, so they run with the tenant 12:34 in the cluster package. Tests which need several
  tenants are in `vm-storage-cluster/src/cluster_tests`. `HAS_TENANTS` marks the checks which Go has only in its cluster version.
- `tools/tenant_format/run.sh` compares the encodings with Go, `tools/tenant_format/exchange.py` passes data dirs between the official
  binaries and the port.
- As in Go, `search_tenants` skips a legacy index if the tenant 0:0 has no series there since the start of the time range.

- App crates which serve both versions follow the same rule: `vmstorage` compiles files of `vm-app-storage`, `vm-rpc` those of `vmselectapi`. The storage is a
  renamed dependency there, so these files name it `vm_storage` in both versions. They take the tenant from the query or as an argument.
- Go tests which the cluster version skips are run there too if the code is shared (`TestGetSearchMaxMetrics`).
- `vm-promql`, `vm-graphite` and `vm-app-select` have a `product.rs` each with what differs between the versions, and `vm-promql-cluster`, `vm-graphite-cluster` and
  `vmselect` have their own one. In the single-node packages its types take no space. Shared files don't ask which version they are in; they use the items of `product.rs`.
- The key of the rollup result cache starts with the tenant. The key of a multi-tenant query contains all its tenants and has another type byte, so it can't
  be equal to the one of a single tenant.
- `vmselect` creates a `NetStorage` for every request. It has the tenant, whether partial responses are denied, and whether some data was missing. It has the
  methods of the single-node `NetStorage`, so the handlers are shared.

## Partial ports
These checks of ported Go tests have no Rust counterpart, as the API differs. Everything else of these tests is ported.

| Go test | Left out | Reason |
|---|---|---|
| `lib/storage` `TestAppendPartsToMerge` | appending to a non-empty slice, in all 18 cases | `parts_to_merge` returns a new list |
| `lib/storage` `TestIsSingleMetricNameFilter` | the nil filter `[]*TagFilters{nil}`; the nil and the empty slice are one case | a slice element can't be nil |
| `lib/storage` `TestStorageOpenClose`, `TestStorageAddRows_MaxBackfillAge` | the value `-1` of `Retention` and `MaxBackfillAge`; zero, which Go treats the same, is used | `Duration` can't be negative |
| `lib/promutil` `TestLabels` | `InternStrings`, the `GetLabels`/`PutLabels` pool, `Len()` of nil labels | a `Label` can't hold the `Arc` of an interned string, there is no pool of `Labels`, and a value can't be nil |
