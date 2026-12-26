# esmetrics: VictoriaMetrics v1.159.0 single-node, ported to Rust

Go sources: `~/esmetrics-ref/VictoriaMetrics` (tag v1.159.0), `~/esmetrics-ref/ext/{metricsql,metrics,fastcache}`.

## Definition of done
1. **Scope:** the binary `app/victoria-metrics` and its 155-package dependency closure, plus the external
   `metricsql` parser. Out of scope: vmagent, vmalert, vmauth, vmctl, vmbackup/vmrestore, vmgateway, the
   cluster version, VictoriaLogs, and the vmui frontend sources (its prebuilt static files are served as is).
2. **Unit tests:** `tools/test_manifest.py check` passes: all 978 Go tests are ported or have a written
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
- Hot paths: no per-item allocation, no hashing or comparing the same bytes twice, no trait objects in inner loops.
  `unsafe` needs a `// SAFETY:` comment.
- Files under 800 lines, split by responsibility. No speculative features. Dependencies come from
  `[workspace.dependencies]`; ask before adding one.
- An agent edits only the crates it owns. If another crate needs a change, report it.
- Gate before reporting: `cargo test -p <crate>`, `cargo clippy -p <crate> --all-targets -- -D warnings`, `cargo fmt`.

## Time in tests
Production code reads time only through `vm_runtime::clock`. Go `synctest` tests go into their own integration test
binary (`tests/<name>.rs`) and use `clock::FakeClock`, which is process-wide.

## Measured baseline and levers (2026-12-26, see bench/README.md)
Go v1.159.0, cpu-only, 4000 hosts, 1 day: load CPU 666 s, query CPU 781 s, peak RSS 1078 MB, storage 166 MB
settled / 130 MB merged. `values.bin` is 82-94% of storage; `double-groupby-*` is 98% of query CPU.
- **Storage:** Go's zstd level 5 gives 2.81 bits/sample on the varint deltas; the entropy floor is 2.15. Literal-only
  frames (`ZSTD_compressSequences` with one match-less sequence, Huffman literals forced) give 2.30, compress at
  1.2 ns/sample instead of 16.4 and decompress at 0.55 instead of 1.85. Both Go decoders read them. Repetitive data
  still needs real matches, so the encoder must choose per block and never produce more bytes than Go's level would.
  Unmerged small blocks and `timestamps.bin` (17 MB settled, 1 MB merged) are the other lever.
- **Load CPU:** GC and write barriers ~20%, raw-row sort ~10%, per-field TSID cache lookup on ~200-byte keys 14%.
  Influx rows share tags across fields: hash the tags once per row. Avoid comparison-sorting whole rows.
- **Memory:** over half of Go's heap is buffered MetricNameRaw copies and parsed tag/field arrays; raw rows are 64 B each.
- **Query CPU:** zstd 28%, varint decode ~23%, decimal->float 10%. Use literal-only frames and SIMD varint paths.
