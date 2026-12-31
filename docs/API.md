# Crate API notes for porting agents (written by the crate authors)

## esm-runtime, esm-fs
The existing API (flag!, counter!, infof! and the other log macros, clock, metrics::get_or_create_counter, register_gauge, write_prometheus) keeps its signatures. Behaviour changes: repeated flags now follow Go (last value wins, arrays append), and counter! metrics are now exported at 0 before first use.

STARTUP ORDER: envflag::parse() -> buildinfo::init() -> logger::init(). Do not read any flag before parse(), because Flag::get freezes the value and a later set fails. memory::allowed() and filestream buffers read memory flags on first use.

FLAGS: flag!(X: T, name, default, description [, hint = "2x CPU cores"]). Pass Go's raw description; array, Bytes, duration and Password types append Go's suffix text themselves. Value types in esm_runtime::flagutil: ArrayString, ArrayBool, ArrayInt::new(def), ArrayDuration::new(def), ArrayBytes::new(def), Bytes::new(def) (field .n), DictInt::new(def), RetentionDuration::new("1M"), ExtendedDuration::new("0"), Password::new("flagName") (read with .get_password()). Int array and dict values are i64. Also flagutil::{usage, print_defaults, write_flags (for /flags), register_secret_flag, is_secret_flag, parse_bytes, parse_json_map}.

LOGGING: logger::with_throttler(name, dur).warnf(format_args!(..)) / .errorf(..). Logger settings apply only after logger::init.

QUERY TRACER: Tracer::new(enabled, format_args!(..)), then new_child, printf, donef (all take format_args!), done, add_json(&[u8]), to_json(), to_string(). Methods take &self; Tracer is Clone and Send.

METRICS: esm_runtime::metrics::{Set, register_set, unregister_set, new_/get_or_create_ counter, float_counter, gauge, histogram, summary(_ext), Fast (valyala histogram), write_process_metrics, expose_metadata, validate_metric}. Histogram/Summary::update_duration takes a start from clock::now_nanos(). float_counter! is new. For package-level metrics that must show at 0, use inventory::submit!{ metrics::Init(|| ..) }. appmetrics::write_prometheus_metrics(&mut String) is the /metrics page.

OTHER: cgroup::available_cpus() stands in for GOMAXPROCS. memory::{allowed, remaining}() return usize. ratelimiter::RateLimiter::new(limit, Arc<Counter>, crossbeam Receiver<()>). procutil::{wait_for_sigterm, new_sighup_chan, self_sighup}. syncwg::WaitGroup::{add, done, wait, wait_and_block}. envtemplate::{replace_string, lookup_env}. gofmt has Go's %g, %.3e, %q, Unquote and Duration.String. metricsql's PositiveDurationValue is duplicated privately in flagutil/duration.rs.

VM-FS: esm_fs::fs::{must_sync_path, must_sync_path_and_parent_dir, must_write_sync, must_write_atomic, is_temporary_file_name, must_mkdir_*, must_read_dir, must_remove_dir, must_stop_dir_remover, is_partially_removed_dir, must_hard_link_files, must_symlink_relative, must_copy_*, must_create_flock_file (keep the File alive), must_get_free_space, register_path_fs_metrics, must_read_data, must_write_data, ReaderAt::open(path), MustReadAtCloser::must_read_at(&mut buf, off: u64), ParallelReaderAtOpener, must_close_parallel}. esm_fs::fs::fscore re-exports esm_runtime::fscore.

esm_fs::filestream::{Reader::must_open/open_at, Writer::must_create/open_at, traits ReadCloser and WriteCloser, ParallelFileCreator, ParallelFileOpener, ParallelStreamWriter}. Close is RAII: dropping a Writer flushes and fsyncs, and must_close(self) is an explicit drop. In-memory parts (Go's ByteBuffer or chunkedbuffer) still need impls of ReadCloser, WriteCloser and MustReadAtCloser, added by whoever owns those types or in esm-fs.

After review:
- logger::log(level, file, line, format, args): new `format: &str` parameter. The infof!/warnf!/errorf!/fatalf!/panicf! syntax is unchanged; the first argument must be a format string literal (or concat!).
- LogThrottler::errorf and warnf now take (format, args). Use the new macros throttled_errorf!(lt, "...", ..) and throttled_warnf!(lt, "...", ..). Other branches that call lt.errorf(format_args!(..)) will need this change when merged.
- clock::monotonic_nanos() is new; use it for deadlines and elapsed time. FakeClock::step_wall(nanos) steps only the wall clock. clock::sleep now counts its deadline on the monotonic clock.
- gofmt::Quoted(&str) is new: use it (or {:?}) for %q arguments in log messages, not gofmt::quote.
- vm_fs filestream::Writer fails permanently after its first write error, and must_close/drop then panics, as in Go.
- envtemplate::replace_bytes now preserves non-UTF-8 bytes; public signatures there are unchanged.

## esm-util, esm-cache
regexutil
- The task suggested regex-syntax for simplification, but the Go tables assert Go's regexp/syntax parse tree and string forms, which regex-syntax cannot produce. So Go's parser, printer and simplifier are ported in regexutil::syntax (parse, Regexp, Op, flags). regex-syntax supplies the Unicode tables; matching runs on the regex crate.
- API: Regex::new / PromRegex::new -> Result, match_string(&str), Display; Regex::get_literals; compile(expr) -> CompiledRegex::is_match (use it instead of Regex::new from the regex crate wherever Go semantics matter); simplify_regex / simplify_prom_regex -> (String, String); get_or_values_regex / get_or_values_prom_regex -> Vec<String> (empty = Go nil); remove_start_end_anchors.
- Matching takes &str only; callers holding non-UTF-8 label bytes must convert first.

esm-util
- bytesutil: intern_string, intern_bytes (lossy UTF-8), itoa and FastStringTransformer::transform return Arc<str>. FastStringMatcher::matches. ByteBuffer { b: Vec<u8> }, read_from, write_to, new_reader; ByteBufferPool. resize_* take &mut Vec<u8> and zero new bytes.
- pool::Pool<T> (bounded; get, get_or, put). slicesutil::{extend_capacity, set_length, Buffer, BufferPool}. leveledbytebufferpool::{get, put}. chunkedbuffer::{get, put, Buffer}; Buffer::write_to returns (bytes_written, io::Result<()>).
- uint64set::Set: add, add_multi, has, del, len, union, union_may_own(a: Set) (consumes its argument), intersect, subtract, for_each, append_to(&self, &mut Vec<u64>), marshal, unmarshal, size_bytes, Clone, PartialEq. Go's nil set is Set::default().
- timeutil: parse_duration returns i64 nanoseconds (may be negative); parse_time_at returns i64 nanoseconds; parse_time_msec; try_parse_unix_timestamp -> Option<i64>; add_jitter_to_duration; BackoffTimer::wait(&Receiver<()>); get_local_timezone_offset_nsecs.
- atomicutil::{CachePadded, Uint64, Slice<T>}. Slice::get returns an Arc and takes a read lock, so keep the handle per worker. bloomfilter::Limiter::add also takes a read lock.
- stringsutil: json_string, append_json_string, less_natural, limit_string_len, append_lowercase(&mut Vec<u8>, &str). Also bufferedwriter::get(w), ioutil::{get_first_byte_reader, get_limited_reader}, timerpool::{get, put}, fasttime::{unix_timestamp, unix_date, unix_hour}.

esm-cache
- fastcache::Cache: new, set, get(&mut Vec<u8>, k) (appends), has_get, has, del, set_big, get_big, reset, update_stats(&mut Stats), save_to_file[_concurrent], load_from_file[_max_bytes|_or_new]. Big-value stats are in Stats::big.
- workingsetcache::Cache: new, load, get, has, set, get_big, set_big, must_save, stop(&self) (also on drop), reset, mode() -> u32, update_stats. run_due_tasks and generations are #[doc(hidden)] test hooks standing in for synctest.Wait.
- lrucache::Cache<E: Entry> and blockcache::Cache<B: Block> store and return Arc values. blockcache::Key { part: u64, offset: u64 }: part must be a unique id per part (for example its address).

Local copies for the owning crates to reconcile
- metricsql.DurationValue (esm_util::timeutil), the netutil trivial-network-error check (bufferedwriter), the cgroup CPU count (esm_cache::available_cpus via std::thread::available_parallelism, which may round a fractional quota differently from Go), and fs exists/remove-dir via std::fs instead of esm-fs.

Flags registered with Go names: internStringMaxLen, internStringDisableCache, internStringCacheExpireDuration, blockcache.missesBeforeCaching, prevCacheRemovalPercent, cacheExpireDuration.

After review:
Changes that affect later crates:
- bytesutil::intern_bytes now returns Arc<[u8]> and keeps the bytes. It uses its own map, so a value interned through both intern_bytes and intern_string is stored twice. intern_string and itoa still return Arc<str>.
- FastStringMatcher<S = str> and FastStringTransformer<S = str> are generic. Use ::<[u8]> for values that may not be UTF-8; matches takes &S and transform returns Arc<S>. FastStringMatcher::new now needs the closure argument annotated (|s: &str| or |s: &[u8]|), because a default type parameter does not drive inference. One existing test closure got that annotation; its assertions are unchanged.
- Regex::match_string, PromRegex::match_string and CompiledRegex::is_match accept impl AsRef<[u8]>, so &str callers are unchanged. Expressions are still &str.
- bytesutil::to_unsafe_string is still lossy (from_utf8_lossy). Do not use it on label values that must stay distinct.
- Regex::new and PromRegex::new validate by parsing only. A pattern the Go parser accepts is no longer rejected for compiled size.
- Literal substring search uses libc::memmem through one unsafe block with a SAFETY comment. No new dependencies.

## esm-encoding
GENERAL
- Append-style functions take `dst: &mut Vec<_>` and append. Most decoders leave dst unchanged on error; snappy::decode replaces dst and clears it. Errors are anyhow, so print them with {:#} to get the whole chain as in Go.
- There are no Get/Put pools (Int64s, Uint64s, Uint32s, Float64s, zstd Reader/Writer) and no Extend*Capacity: keep your own Vec and reuse it.

encoding
- marshal_timestamps / marshal_values(dst, items, precision_bits) -> (MarshalType, first_value).
- unmarshal_timestamps / unmarshal_values(dst, src, mt, first, items_count) append. The *_to(dst: &mut [i64], src, mt, first) variants fill a slice and are the fast ones to use in storage; dst contents are unspecified on error.
- MarshalType is a newtype over u8 with constants CONST, DELTA_CONST, ZSTD_NEAREST_DELTA, ZSTD_NEAREST_DELTA2, NEAREST_DELTA, NEAREST_DELTA2, plus needs_validation(). Also check_marshal_type, check_precision_bits, ensure_non_decreasing_sequence.
- marshal_/unmarshal_ for uint16, uint32, uint64, int16, int64, bool, bytes, var_int64, var_uint64. unmarshal_var_* and unmarshal_bytes return Option<(value, consumed)> instead of n <= 0.
- marshal_var_int64s / marshal_var_uint64s append; unmarshal_var_int64s / unmarshal_var_uint64s(dst: &mut [_], src) -> Result<tail>.
- compress_zstd_level, decompress_zstd, decompress_zstd_limited (limit 0 = unlimited), is_zstd. These update the vm_zstd_block_* counters. compress_zstd_level always uses the plain level; frame selection applies only to timestamps and values.

decimal
- append_decimal_to_float, append_float_to_decimal -> exponent, and the slice versions decimals_to_floats / floats_to_decimals (these panic if lengths differ).
- calibrate_scale, from_float, to_float, round_to_decimal_digits, round_to_significant_figures, STALE_NAN, is_stale_nan, is_stale_nan_int64. Conversions follow Go on amd64.

fastnum
- append_{int64,float64}_{zeros,ones} and is_{int64,float64}_{zeros,ones}.

zstd
- compress_level, decompress, decompress_limited.
- Reader<R: Read> with new and reset. Writer<W: Write> with new(w, level), flush and finish(); dropping a Writer discards buffered data.

snappy
- decode(dst, src, max_size) and encode(dst, src) replace dst; encode is an addition. A limit of 0 means unlimited.

OTHER
- esm-encoding no longer lists esm-util as a dependency, so Cargo.lock changed by one line.
- src/go_rand.rs with testdata/go_rand.bin is a test-only port of Go's math/rand (seeded source, NormFloat64, Int63n, Float64), checked against Go 1.27.5. Other crates that port tests using rand.NewSource may want to share it.

## metricsql
Entry points:
- parse(&str) -> anyhow::Result<Expr>
- prettify(&str), expand_with_exprs(&str)
- optimize(&Expr) -> Expr, pushdown_binary_op_filters(&Expr, &[LabelFilter]) -> Expr
- trim_filters_by_group_modifier(Vec<LabelFilter>, &BinaryOpExpr)
- compile_regexp / compile_regexp_anchored -> Result<Arc<Regexp>>
- duration_value / positive_duration_value
- is_likely_invalid, is_supported_function, is_aggr_func, is_rollup_func, is_transform_func, is_binary_op_cmp
- get_rollup_arg_idx(&FuncExpr) -> Option<usize> (Go returns -1)
- binaryop::* (mod_ is named modulo, If is named if_)

AST:
- Expr is an owned enum with Box/Vec children, so clone is a deep O(n) copy and PartialEq is structural. Wrap it in Arc for the parse cache.
- Variants: Number, String, Duration, Metric, Rollup, Func, AggrFunc, BinaryOp, Parens, With. parse never returns Parens or With.
- Go's AppendString is append_string(&mut String); Expr also implements Display.
- MetricExpr.label_filterss is public. BinaryOpExpr.bool_modifier is Go's Bool.
- fill() is told apart from fill_left() fill_right() by the two sides sharing one Arc.
- DurationExpr::new(&str) validates; .duration(step) returns ms.

Traversal: visit_all(&Expr, &mut |Node|) yields Node::{Expr, Modifier, Duration, Prefix} in Go's order. visit_all_mut(&mut Expr, &mut |&mut Expr|) is for the rewrites exec.go does in place.

For the server and promql ports:
- optimize and pushdown_binary_op_filters re-parse the expression, as Go's Clone does, because results depend on it.
- parse and prettify spawn a thread with a 64 MiB stack for queries over 256 bytes or containing 'with'. This also applies to the re-parse inside optimize and pushdown, and pushdown sits on the eval path.
- Call register_regexp_cache_metrics() at startup; Go registers these gauges at init.
- Regexp derefs to regex::Regex, and as_str() returns the Go source. Go and Rust replacement-template syntax differ ($1x, for example), so label_replace needs care.
- parse takes &str, so the HTTP layer must handle non-UTF-8 input.
- New crate dependencies: esm-runtime (metrics) and parking_lot.

After review:
Breaking changes, with no other crate depending on metricsql yet:
- `StringExpr.s`, `LabelFilter.value` and `LabelFilter.label` are now `Vec<u8>`.
- `StringExpr::new` takes `impl Into<Vec<u8>>`, so `&str` and `String` still work.
- `compile_regexp` and `compile_regexp_anchored` still take `&str`.

For consumers: label names and values may be invalid UTF-8. To match such input the way Go's regexp does, convert each invalid byte to one U+FFFD first. `String::from_utf8_lossy` is not the same, because it can merge several bytes into one replacement character.

## esm-mergeset
Exports of vm_mergeset: Table, TableSearch, TableMetrics, Item, PrepareBlockCallback, FlushCallback, set_index_blocks_cache_size, set_data_blocks_cache_size, set_data_blocks_sparse_cache_size (all take usize; 0 = default).

TYPES
- Item { start: u32, end: u32 }, with bytes(self, data: &[u8]) -> &[u8].
- type PrepareBlockCallback = Arc<dyn Fn(&mut Vec<u8>, &mut Vec<Item>) + Send + Sync>. It edits data and items in place, where Go returns them. The result must be sorted, and the first and last items must be unchanged.
- type FlushCallback = Box<dyn Fn() + Send + Sync>.

TABLE
- Table::must_open(path: impl AsRef<Path>, flush_interval: Duration, flush_callback: Option<FlushCallback>, flush_callback_interval: Duration, prepare_block: Option<PrepareBlockCallback>, is_read_only: Arc<AtomicBool>) -> Table. Duration::ZERO as flush_callback_interval means 10 s. flush_interval is at least 1 s.
- must_close(self). Dropping a Table also flushes and closes it, unless the thread is panicking. It panics if a TableSearch still holds parts, so close or drop searches first.
- path() -> &Path
- add_items<'a>(&self, impl IntoIterator<Item = &'a [u8]>). Items needn't be collected into a Vec. Items over 64 KiB are logged and dropped.
- debug_flush(&self), notify_read_write_mode(&self)
- update_metrics(&self, &mut TableMetrics). TableMetrics has Go's fields in snake_case, plus total_items_count(). Counters add up over tables; cache fields are overwritten, as in Go. Cache size, requests and misses read 0 until the first search.
- create_snapshot_at(&self, dst: impl AsRef<Path>, check_cancelled: impl Fn() -> anyhow::Result<()>) -> anyhow::Result<()>. The closure replaces ctx: return Err("context canceled") or similar to stop. legacy_create_snapshot_at has the same signature and also logs.
- Go's deprecated MustCreateSnapshotAt isn't ported.

TABLESEARCH (Default, reusable; owns references to parts, so it doesn't borrow the table and can be pooled)
- TableSearch::new(&Table, sparse: bool), or init(&mut self, &Table, sparse: bool), which closes the previous search and keeps the buffers.
- seek(&mut self, k: &[u8]) returns nothing; its error is returned by the next next_item.
- next_item(&mut self) -> anyhow::Result<bool>; false = no more items. There is no separate Error() method. Errors persist until the next init.
- first_item_with_prefix(&mut self, prefix: &[u8]) -> anyhow::Result<bool>; false = Go's io.EOF.
- item(&self) -> &[u8], valid until the next call that moves the cursor.
- must_close(&mut self); also done on drop.

DEPENDENCIES: esm-mergeset now uses serde and serde_json, with tempfile for tests (all workspace dependencies), and no longer lists crossbeam-channel.

After review:
No signature changes. There are two deliberate differences from Go v1.159.0:
(1) Table::create_snapshot_at and legacy_create_snapshot_at wait for concurrent pending-item flushes and for running merges of in-memory parts, so they can block for that long. Calling debug_flush and then taking a snapshot no longer loses items.
(2) Data blocks with items_block_size == 0 (all items identical) bypass the indexdb/dataBlocks and dataBlocksSparse caches, so they do not count in those caches' request and miss metrics.
The on-disk format is unchanged. Go v1.159.0 still returns wrong items for tables containing such blocks, whichever program wrote them; that is a bug in Go's reader.

## esm-storage-data
MODULES
- esm_storage::storage::{tsid, time, block, block_header, block_ref, block_stream_reader, block_stream_writer, merge, dedup, inmemory_part, part, part_header, metaindex_row, raw_row, partition, partition_search, metric_name, tag_filters, index_key, filenames, metricnamestats, metricsmetadata}
- esm_storage::{snapshotutil, timeserieslimits, backupnames}
- New dependencies, all from the workspace: flate2, serde, serde_json, xxhash-rust; tempfile for tests.

PARTITION
- Partition<I: PartitionIndex> is always used as Arc<Partition<I>>. The trait has: type Metrics, deleted_metric_ids() -> Arc<uint64set::Set>, notify_read_write_mode, debug_flush, create_snapshot_at(check_canceled, path), update_metrics, must_close(&self). Reach the index via pt.idb().
- Partition::must_create(timestamp, small, big, indexdb, env, open_index) and must_open(small_parts, big_parts, indexdb_parts, env, open_index). open_index: FnOnce(IndexArgs { id, tr, name, path }) -> I.
- env is Arc<PartitionEnv { retention_msecs, is_read_only: AtomicBool }>, shared by the storage with all its partitions.
- Methods: add_rows(&[RawRow]), debug_flush, must_close, delete_data (Go's Drop; call it after must_close), force_merge_all_parts(&AtomicBool), is_final_dedup_needed, set_dedup_scheduled, create_snapshot_at(&dyn Fn() -> Result<()>, small, big, indexdb), update_metrics(&mut PartitionMetrics<I::Metrics>), has_timestamp, time_range, name, *_path. Also partition::set_data_flush_interval.
- Pass rows in reused chunks. Slot lookup is almost free when series come in the same order as before.

SEARCH
- PartitionSearch::new(&pt, &Arc<Vec<Tsid>>, tr)?, next_block() -> Result<bool>, block_ref() -> Option<&BlockRef>, sort_key() for merging partitions in table search. tsids must be sorted. Drop it before must_close; there is no MustClose or Error.
- BlockRef: must_read_block(&mut Block), marshal, from_marshaled(PartRef, data), part_ref(). PartRef is Arc<Part>, so cloning a BlockRef costs one atomic increment. Files of merged parts are deleted when the last Arc<Part> is dropped.
- Block: unmarshal_data()?, append_rows_with_time_range_filter, rows(), header(), marshal_portable/unmarshal_portable. Consecutive blocks with equal timestamps_block_offset share marshaled timestamps, but min_timestamp and marshal type may differ, so compare those too before reusing decoded timestamps.

PARTS AND MERGES
- InmemoryPart::{from_rows, from_raw_rows, from_raw_rowss, must_store_to_disk}; RawRows::{with_max_capacity, extend, recycle}.
- BlockStreamReader::{from_inmemory_part(Arc), from_file_part(path)}; next_block() -> Result<bool>.
- BlockStreamWriter::{from_inmemory_part(&mut mp, level), from_file_part(path, nocache, level)}; must_close() returns PartHeader.
- merge_block_streams consumes the writer and returns PartHeader. Check for a stopped merge with merge::is_forcibly_stopped(&err).

INDEX HELPERS (from index_db.go, needed by tag_filters; extend rather than duplicate)
- index_key: NS_PREFIX_*, COMPOSITE_TAG_KEY_PREFIX, GRAPHITE_REVERSE_TAG_KEY, marshal_common_prefix, marshal_/unmarshal_composite_tag_key, reverse_bytes, marshal_tag_value, unmarshal_tag_value.
- TagFilters::{new, add, add_graphite_query, reset}; TagFilter::{new, less, is_match, match_suffix, marshal} with public fields. or_suffixes and regexp_prefix are bytes. convert_to_composite_tag_filterss takes and returns Arc<TagFilters>. search.go's TagFilter type is NOT ported and will need another name.
- MetricName { metric_group, tags: Vec<Tag { key, value }> }: use clone_from for CopyFrom. get_tag_value returns Option. set_tag is SetTagBytes. marshal_metric_name_raw takes an iterator of (name, value) byte slices and treats __name__ as the empty name.

METRICS TO EXPORT IN STORAGE
- dedup::DEDUPS_DURING_MERGE; block_stream_writer::{TIMESTAMPS_BLOCKS_MERGED, TIMESTAMPS_BYTES_SAVED}; tag_filters::{COMPOSITE_FILTER_SUCCESS_CONVERSIONS, COMPOSITE_FILTER_MISSING_CONVERSIONS, regexp_cache_*, regexp_prefixes_cache_*}.

SIDE PACKAGES (no dependency on esm-protocol)
- timeserieslimits::is_exceeding takes a cloneable ExactSizeIterator of (name, value) byte slices. is_metric_metadata_exceeding(name, help, unit) and is_prometheus_metadata_exceeding(metric, help) take byte slices.
- metricnamestats::Tracker: Go's nil tracker is Option<Tracker> at the caller. `le` is Option<u64> (Go's negative value is None). must_close(self) saves the state.
- metricsmetadata::Row.metric_type is u32 (prompb.MetricType). Storage::get returns Vec<Arc<Row>>, and limit 0 means unlimited. clean_by_timeout is a hidden hook for fake-clock tests.
- dedup::deduplicate_samples works in place and returns the new length; the caller truncates.
- snapshotutil::time returns Unix seconds.

After review:
No public API change. The new find() is private to storage::tag_filters. From the review, for the next agent (not changed or verified here): timeserieslimits::is_exceeding has no limits before init(), while Go's package defaults are 40 labels, 256-byte names and 4096-byte values, so init() must run before the self-scraper.

## esm-http
## esm-http

SERVER (`esm_http::httpserver`)
- `serve(&addrs, handler(|w: &mut ResponseWriter, r: &mut Request| -> bool {..}), ServeOptions{use_proxy_protocol, disable_builtin_routes})` binds synchronously (fatal on error), logs "started server at http://<addr>/" and returns. `local_addr(addr)` gives the bound port for ":0". `stop(&addrs)` does the graceful shutdown. The app declares -httpListenAddr itself and calls `check_health(&addrs)` for -healthcheck.
- Request: public fields `method, url (url.path is decoded and has pathPrefix removed), request_uri, headers, host, remote_addr, content_length, body`. `body: Body` implements `Read`, streams from the socket and can be moved to another thread. Methods: `path(), header(name), query(), form_value(key) (&mut self), form(), post_form(), parse_form(), basic_auth(), is_canceled(), cancel_channel()`. Tests: `Request::new(method, target)?.with_header(..).with_body(..)` and `ResponseWriter::recorder()` with `status()/headers()/body()`.
- ResponseWriter implements `io::Write`; `set_header, headers_mut, write_header(status), error(msg, status) (http.Error), flush, abort, started()`. gzip, chunking, Content-Length and Content-Type sniffing are automatic. `write!` on it needs `use std::io::Write`.
- Errors: `errorf(w, r, &anyhow::Error)`, `send_error`, `with_status_code(err, code)`, `invalid_param_error`, `send_prometheus_error(w, r, &err)`, `UserReadableError{err}`, `redirect`, `get_quoted_remote_addr`, `get_request_uri(&mut r)`, `log_error`, `write_api_help`.
- Also `check_auth_flag(w, r, &Password)`, `check_basic_auth`, `check_csrf`, `enable_cors`, `get_path_prefix`, `register_auth_key_protected_paths(f)` (once, before serve), `parse_path(_and_headers)`, `is_tls(idx)`. The built-in routes include /metrics (appmetrics) and /flags.

CLIENT (`esm_http::client`)
- `Request::new(method, url)?.with_body(bytes)`, fields `headers, host, deadline`. `Client{transport: Arc<dyn RoundTripper>, timeout, follow_redirects}`, `Client::default().send(req)`. Non-2xx is not an error. `Response{status, headers, content_length, body: Box<dyn Read + Send>}`, `.bytes()`. `Response::new(status, body)` for fake round trippers.
- `Transport::default()` then assign fields (`dial, tls, proxy: Proxy::{Environment,None,Url}, proxy_auth, disable_keep_alives, max_idle_conns_per_host, response_header_timeout, disable_compression`). It can't be built with struct update syntax. gzip is requested and decoded transparently.
- `read_file_or_http` / `read_password_from_file_or_http` (with https), `fetch_url`.

OTHER
- `url::{Url, Userinfo, Values, query_escape, path_escape, query_unescape}` is Go's net/url subset. `headers::Headers` is used by server and client.
- `httputil::{get_int, get_bool, get_duration (ms), get_time (ms), get_query_arg_or_header(_array), check_url, new_transport(metrics_prefix), new_load_balancer_transport(rt, &url) -> (rt, url)}`.
- `promauth`: `HttpClientConfig / ProxyClientConfig / OAuth2Config / TlsConfig / BasicAuthConfig / Authorization` with `from_yaml(&Yaml)`, `set_yaml_field(key, &Yaml) -> Result<bool>` (for Go's `yaml:",inline"`), `to_yaml(&mut Hash)` (secrets masked) and `new_config(base_dir) -> Config`. `Config`: `set_headers(&mut client::Request, set_auth)`, `get_auth_header()`, `get_tls_config()`, `headers_no_auth_string()`, `new_round_tripper(Transport)`; `Display` is the equality key. `promauth::yaml::{parse, string, boolean, string_list, mapping, fill}` gives yaml.UnmarshalStrict behaviour for other config parsers.
- `proxy::ProxyUrl` (`str::parse`, `auth_header`, `set_headers`, `new_dial_func(Option<Arc<Config>>)`).
- `netutil::{split_host_port, join_host_port, normalize_addr, is_trivial_network_error, TcpListener, UnixListener, DialFunc, dial_maybe_srv, new_stat_dial_func, tcp_network, enable_ipv6, dns::{Resolver, resolver, set_resolver}}`. `tls::{TlsConfig, CertPool, x509_key_pair}` is the client TLS config.
- `auth::{Token::new, Token::new_possible_multitenant, token_string}`.
- `writeconcurrencylimiter::{Reader::new(r)?, inc_concurrency, dec_concurrency}`; a queue timeout is a 503 `ErrorWithStatusCode`, also through `io::Error`.
- `pushmetrics::{init_secret_flags (before logger init), init, init_with, stop, stop_and_push}`.
- `awsapi::{Config::new(ConfigOptions), get_ec2_api_response, sign_request(&mut Request, payload_hash), hash_hex, Filter, get_filters_query_string, xml::parse}` (the XML reader is reusable for EC2 responses).
- `htmlcomponents::{common_header, navbar, error_notification}(&mut String, ..)`.
- `handshake::{Conn, SocketConn, pipe, BufferedConn, vminsert_*/vmselect_* , is_tcp_healthcheck, is_client_network_error}`; deadlines are `esm_runtime::clock::monotonic_nanos` values.

STARTUP: nothing extra is needed besides `pushmetrics::init_secret_flags()` and `pushmetrics::init()`.

After review:
- url::Values: the tuple field `.0` is now private. Use iter() or iter_bytes(). New: get_bytes, get_all_bytes, add_bytes, parse_bytes_into. get, get_all and iter show invalid UTF-8 as U+FFFD, while lookups compare bytes.
- url: new query_escape_bytes and Url::path_bytes(). Use path_bytes() for label names taken from the path.
- Headers: new add_bytes and value_bytes.
- Request: new form_value_bytes. form_value now reads multipart/form-data when the form has not been parsed yet, as Go's FormValue does, and this consumes the body.
- promauth::yaml::parse: plain non-null scalars are now Yaml::Real holding the source text, and Yaml::String means quoted or !!str. It never returns Integer or Boolean, so other config parsers must use yaml::string and yaml::boolean, or parse numbers from the text.
- netutil Stream trait: new handshake(deadline) and close_notify(), with no-op defaults. Any wrapper placed around a TLS stream must forward them.
- Chunked parsing is now as strict as Go's on the client as well as the server.
- Client TLS handshakes now happen at connect time, limited to 10 s or the request deadline if sooner. The server limits its handshake to 5 s.

## esm-protocol
STARTUP
- Call protoparser::protoparserutil::start_unmarshal_workers() and stop_unmarshal_workers(). Without workers, stream parsers run inline on the calling thread.
- Call protoparser::opentelemetry::stream::init_decode_options() after flag parsing.

INFLUX
- protoparser::influx::stream::parse(reader, encoding, is_stream_mode, precision, db, callback).
- callback: Fn(&str db, &influx::Rows) -> Result<()> + Send + Sync + 'static. In stream mode it may run concurrently.
- Rows::iter() yields Row { measurement: &[u8], tags: &[Tag{key,value}], fields: &[Field{key,value:f64}], timestamp } in ms. Slices borrow the request buffer, so the insert layer can hash measurement and tags once per line.

OTHER PARSERS
- prometheus::stream::parse(r, default_ts, encoding, limit_concurrency, enable_metadata, callback(&Rows, &[Metadata]), err_logger).
- graphite, opentsdb, opentsdbhttp and csvimport share protoparser::rows::Rows: Row { metric, tags: &[prompb::Label], value, timestamp }.
- vmimport and zabbixconnector give &[Row] with owned bytes. datadog* and newrelic give owned structs.
- promremotewrite::stream::parse and opentelemetry::stream::parse_stream give &prompb::WriteRequest: timeseries() yields { labels, samples }, plus metadata. The OpenTelemetry callback can run several times per request.
- native::stream::parse gives Block { metric_name, data, time_range } undecoded. The callback must decode them with esm-storage, filter by time range, and return the row count or BlockError::{Parse, Process}.

HTTP LAYER
- Parsers take impl Read plus plain strings (encoding, content type, CSV format arg), not a request object.
- protoparserutil has get_extra_labels(decoded_path, query_args), parse_request_uri, get_timestamp(arg) and handle_vm_proto_server_handshake(arg).
- Response bodies are returned as strings: influxutil::{write_database_names, HEALTH_CHECK_RESPONSE} and opentelemetry::firehose::response_body.
- A limiter timeout is a writeconcurrencylimiter::ErrorWithStatusCode (503) inside the anyhow chain. Print errors with {:#}.

LABELS AND RELABELING
- prompb::Label { name, value } are Cow<[u8]>. MetricMetadata name, help and unit changed to Cow<[u8]>.
- promutil::Labels<'a> { labels: Vec<Label<'a>> }.
- promrelabel::ParsedConfigs::apply(&mut Vec<Label>, offset); finalize_labels and sort_labels work in place.
- IfExpression::{parse, from_metric_expr, matches}.

SHARED HELPERS
- esm_protocol::fastfloat is a port of valyala fastfloat. Other crates should use it instead of str::parse where Go does.

After review:
Public breaks. No other crate in this worktree uses esm-protocol, but branches that add users need these.
- ingestserver::opentsdbhttp: HttpRequest is now HttpRequest<'a> { uri, content_encoding, body: &'a mut dyn Read }, and HttpHandler takes &mut HttpRequest<'_>. The handler must read the body and enforce size limits, which protoparser::opentsdbhttp::stream::parse(req.body, ..) does.
- ingestserver::ConnsMap::add takes &Arc<TcpStream>.
- protoparser::vmimport: unmarshal_rows is removed. Use Rows::unmarshal(&block), iter() yielding Row { tags, values, timestamps }, and recycle(). Tag has Cow fields, and the stream callback takes &Rows.
- protoparser::zabbixconnector: unmarshal_rows is removed. Use Rows::unmarshal(&block, &mut scratch, &options). Row and Tag are borrowed, and the stream callback takes &Rows.
- promrelabel::ParsedConfigs::apply and apply_debug now borrow the configs for the labels' lifetime (&'a self), so the configs must outlive the label vector.

## esm-promql
All in esm_promql::promql.

Running a query: `exec(&Tracer, &EvalConfig, q, is_first_point_only) -> Result<Vec<Timeseries>>`. It returns Timeseries { metric_name, values, timestamps: Arc<[i64]> } in place of netstorage.Result, with tags sorted. EvalConfig::storage (Option<Arc<dyn QueryStorage>>) must be set on every config, even for queries without a selector, because subqueries take the worker count from it. `adjust_start_end(start, end, step)` and `validate_max_points_per_series` are for the Prometheus handlers.

For netstorage, implement in series_source:
- `QueryStorage { search(&Tracer, &SearchQuery, &Deadline) -> Result<Box<dyn SeriesSet>>; max_workers() -> usize }`, Send + Sync.
- `SeriesSet { len(); run_parallel(Box<Self>, &Tracer, &SeriesFn) -> Result<()> }`. Dropping the set cancels the search.
- The callback is `dyn Fn(&mut Series, worker_id) -> Result<()> + Sync`, where Series { metric_name, values: Vec<f64>, timestamps: Vec<i64> } is a per-worker buffer to reuse. The callback modifies it, including dropping stale NaNs.
- worker_id must be below max_workers(), and one worker handles one series at a time. Give series i to worker i % workers, as Go does, so unsorted output keeps Go's order.
- SearchQuery::new clamps a negative start to 0 and turns max_metrics 0 into 2e9, as storage.NewSearchQuery does.
- search.maxWorkersPerQuery is not registered; netstorage owns it.

Rollup result cache (rollup_result_cache): call `init_rollup_result_cache(path)` at startup, with an empty path for no persistence, and `stop_rollup_result_cache()` at shutdown. `reset_rollup_result_cache()` serves the reset endpoint. The insert path calls `reset_rollup_result_cache_if_needed(&[R])` where R: IngestedRow { timestamp(), describe() }.

Errors: use `err.downcast_ref::<UserReadableError>()` or `::<InvalidParamError>()`; these work through added context, and only the outermost UserReadableError is reachable.

Startup: call parse_cache::register_metrics() and metricsql::register_regexp_cache_metrics().

Flags registered here now (registering them again panics): search.disableCache, search.maxPointsSubqueryPerTimeseries, search.maxMemoryPerQuery, search.logQueryMemoryUsage, search.noStaleMarkers, search.minWindowForInstantRollupOptimization, search.maxBinaryOpPushdownLabelValues, search.maxResponseSeries, search.disableImplicitConversion, search.logImplicitConversion, search.cacheTimestampOffset, search.disableAutoCacheReset, search.resetRollupResultCacheOnStartup, in addition to the ones from the function library.

Workspace: Cargo.lock changed because esm-promql now depends on esm-fs and has a serde_json dev-dependency.

After review:
esm_promql::searchutil::Deadline has new methods: cancel() (no effect once the deadline has passed), is_done() (canceled or timed out) and err() -> Option<anyhow::Error>. exceeded() still means timeout only, so callers that must stop should use is_done() or err().

New esm_promql::promql::CanceledError ("context canceled"): the HTTP layer should detect it with err.downcast_ref::<CanceledError>() and neither count nor log the request.

The QueryStorage and SeriesSet signatures are unchanged; the SeriesSet docs now require returning Deadline::err when stopping early.

Evaluation threads: at most 1024 per process. The extra stack-size thread that exec starts for long queries is not counted, and exec returns an error if it cannot start.

crates/esm-runtime/src/tz/zoneinfo.zip (408467 bytes) is lib/time/zoneinfo.zip from the Go 1.27.5 toolchain (tzdata 2026c), byte-identical to the data in its time/tzdata package. It is embedded with include_bytes!, adds no dependency, and should be updated when the pinned Go version changes. Other crates that need Go time zone behaviour cannot use it yet, because the loader is crate-private.

## esm-storage (index)
OPENING
- IndexDbEnv::new(disable_per_day_index, min_timestamp_for_composite_index, is_read_only: Arc<AtomicBool>, metric_id_cache, metric_name_cache) holds everything the index needs from the storage. The storage creates or loads both workingsetcache::Cache values, and must save and stop them itself via the public fields env.metric_id_cache (MetricID->TSID) and env.metric_name_cache. Entries use Go's in-memory layout.
- Pass the same Arc<AtomicBool> to PartitionEnv.is_read_only and to IndexDbEnv.
- Partition::must_create / must_open(.., IndexDb::opener(&env)) gives a Partition<IndexDb>. Reach the index via pt.idb(). For PartitionIndex methods (debug_flush, must_close, deleted_metric_ids -> Arc<Set>, update_metrics, create_snapshot_at) import the trait.
- index_db::set_tag_filters_cache_size(usize), 0 = default. Call it before opening the storage.

INGESTION
- generate_tsid(&MetricName) -> Tsid; the tags must be sorted.
- db.create_all_indexes(date, &tsid, metric_name), create_global_indexes(&tsid, metric_name), create_per_day_indexes(date, &tsid, metric_name). metric_name is the output of MetricName::marshal after sort_tags, not the MetricName itself. Each call does nothing if that kind of index is disabled.
- let mut is = db.index_search(); then get_tsid_by_metric_name(&name, date) -> Option<Tsid>, has_date_metric_id(date, id), has_metric_id(id), search_tsid(date, id), search_metric_name(&mut dst, date, id) -> bool. Keep one IndexSearch per batch. It sees only entries visible when it was created. Drop it before closing the index.
- db.date_metric_id_cache().has(date, id) / set(date, id) for Go's updatePerDateData. has() is cheap on the fast path (a per-thread-stripe read lock).

SEARCH
- ctx is partition::CancelCheck = &(dyn Fn() -> Result<()> + Sync). Return Err("context canceled") or a deadline error to stop. It is polled every 4K-64K iterations and while waiting for the concurrency limit.
- search_tsids(ctx, qt, &[Arc<TagFilters>], tr, max_metrics) -> sorted Vec<Tsid>; search_metric_names -> Vec<Vec<u8>> of marshaled names in any order; search_label_names and search_label_values -> StringSet (HashSet<Vec<u8>>); search_tag_value_suffixes; search_graphite_paths; get_series_count(ctx); get_tsdb_status -> TsdbStatus; delete_series -> Arc<Set>.
- Label names and values are bytes, since they may be invalid UTF-8. Out-of-range requests return empty results, as in Go. contains_time_range(tr) -> Option<TimeRange> (adjusted).
- TsdbStatus.series_query_stats_by_metric_name is left empty for the storage to fill.
- MetricNameSearch::new(env, Vec<I: AsRef<IndexDb>>, use_sparse_cache). Pass the references in this order: partitions, current legacy index, previous legacy index. They must keep the indexes open. search(&mut dst, date, metric_id) -> bool appends the name.

LEGACY
- LegacyIndexDb::must_open(path, env) -> Arc<Self>; idb(), schedule_to_drop(), must_close(self: Arc) (exits the process if other references exist), update_metrics. The reference count is the Arc: dropping the last one closes the index and deletes it if scheduled. For snapshots use idb().table().legacy_create_snapshot_at. Go's legacyIndexDBs pair and table opening (storage_legacy.go) are not ported.

HELPERS
- metric_name::MarshaledMetricName::new(&[u8]) gives the escaped group and tags without allocating. MetricName::unmarshal reuses the memory of the previous name.
- env.was_metric_id_missing_before(id) is Go's wasMetricIDMissingBefore.

METRICS
- IndexDbMetrics has Go's fields in snake_case, with mergeset metrics in table_metrics.

TESTS
- For index unit tests see storage::index_db::tests: TestIndexDb, new_test_env, new_tfs, get_or_create_tsid, NO_DEADLINE, no_trace.
- With FakeClock, call run_due_rotations() on the metric id caches after advancing the time.
- Tests that call set_dedup_interval need their own test binary, because the interval is process-wide.

## esm-storage (storage, table, search, ingestion)
All names below are in esm_storage::storage. ctx is partition::CancelCheck = &(dyn Fn() -> Result<()> + Sync). qt is &Tracer. Names and values are bytes.

OPENING
- Storage::must_open(path, OpenOptions { .. }) -> Arc<Storage>. Zero Duration or usize fields mean defaults (max retention, 2 days of future retention, 1h prefill, no limits).
- s.must_close() takes &self. Drop every Search, RowsInserter and partition reference first, otherwise it panics about refCount. Dropping the Arc without must_close loses unflushed data.
- Call these before opening: tsdb::{set_tsid_cache_size, set_metric_name_cache_size, set_metric_names_stats_cache_size, set_metadata_storage_size, set_free_disk_space_limit, legacy_set_retention_timezone_offset(secs)}, table::set_final_dedup_schedule_interval, partition::set_data_flush_interval, dedup::set_dedup_interval, index_db::set_tag_filters_cache_size.

INGESTION
- let mut ins = s.rows_inserter(precision_bits); ins.add(labels, &[Sample { metric_group, timestamp, value }]); the last block is added on drop. Use one inserter per request or chunk and keep it short-lived, because it caches the time and holds a partition open. Reuse the handler's buffers: nothing passed to add() is kept.
- labels = metric_name::marshal_metric_name_raw(&mut buf, (name, value) pairs) WITHOUT __name__. metric_group is the plain metric name, for example b"cpu_usage_user". The key equals Go's raw name with the metric group stored last, as in Go's Influx handler. labels may be empty.
- Protocols without shared labels call add() with one sample. Pass many samples of one series in a single call.
- Keep the order of metric groups the same for all label sets when possible, since the cache guesses positions.
- s.add_rows(&[MetricRow { metric_name_raw: Vec<u8>, timestamp, value }], precision_bits) has Go's semantics; it costs about 2x more CPU.
- s.register_metric_names(qt, &[MetricRow]); s.add_metadata_rows(&[Row]); s.get_metadata_rows(qt, limit, name); s.set_log_new_series_until(ts).
- The storage doesn't reject rows in read-only mode, as in Go: check s.is_read_only() in the insert API.
- The number of concurrent inserters should be limited to the number of CPUs. Handlers should stay on the same thread, since every thread has a preferred raw-row shard.

SEARCH
- let mut sr = Search::new(ctx, qt, &s, &[Arc<TagFilters>], tr, max_metrics)?; sr.series_count(); while sr.next_metric_block(ctx)? { sr.metric_name() /* marshaled: MetricName::unmarshal */; sr.block_ref().unwrap().must_read_block(&mut block) }. Dropping it is Go's MustClose. Errors are permanent and already contain the filters and the time range. A BlockRef may be cloned and used after the search moves on.
- s.search_metric_names, search_label_names, search_label_values, search_tag_value_suffixes and search_graphite_paths return Vec<Vec<u8>> in arbitrary order; sort in vmselect as Go does. s.search_tsids is sorted.
- s.delete_series -> usize; s.get_series_count(ctx); s.get_tsdb_status(ctx, qt, tfss, date, focus_label, top_n, max_metrics) -> TsdbStatus including query stats; s.get_metric_names_stats(limit, le: Option<u64>, match_pattern); s.reset_metric_names_stats().
- SearchQuery and SearchTagFilter (Go's search.go TagFilter), TenantToken and MetricBlock are ported. SearchQuery::new(start, end, filters, 0) means no limit.

MAINTENANCE
- s.create_snapshot(ctx) -> Result<String>, must_list_snapshots, delete_snapshot(name), must_delete_stale_snapshots(max_age), force_merge_partitions(prefix), debug_flush.

METRICS
- s.update_metrics(&mut Metrics). Fields have Go's names in snake_case, except: tsid_cache, metric_id_cache and metric_name_cache are CacheMetrics structs. table_metrics.total is Go's embedded partitionMetrics, table_metrics.last_partition is LastPartition, and the index metrics are in .index_db_metrics.

TESTS
- crates/esm-storage/tests/testutil/mod.rs has the shared helpers (generate_metric_rows, check_search_result, convert_to_legacy, tag_filters, date and others). Unit tests use it as crate::testutil.
- With FakeClock: advance the clock in steps and call s.run_due_tasks() after each step; see Clock::sleep in tests/storage_synctest.rs. Flushing of parts to files is not covered by it, so poll for that.
- Hidden hooks (#[doc(hidden)]): curr_hour_metric_ids, next_day_metric_ids, pending_next_day_metric_ids_len, update_curr_hour_metric_ids, reset_and_save_tsid_cache, legacy_index_dbs, legacy_must_rotate_index_db, search_index_dbs. s.table() is a regular public method.
- Compatibility and benchmarks: crates/esm-storage/gocompat/run.sh check | bench | bench-index | bench-ingest (GOCOMPAT_STEPS sets the samples per series, 1000 by default).

## impl:streamaggr
esm-streamaggr (items are re-exported at the crate root from `esm_streamaggr::streamaggr`):
- `PushFunc = Arc<dyn Fn(&[prompb::TimeSeries]) + Send + Sync>`. It may be called concurrently.
- `load_from_file(path, push_func, Option<Options>, alias)` and `load_from_data(data, ..)` return `Result<Aggregators>`.
- `Aggregators::push(&self, &[TimeSeries], &mut Vec<u32>)` sets match_idxs[i] to 1 for series that were used.
- `Aggregators::reload()` returns `Result<Option<Aggregators>>`. `None` means the config is unchanged. On `Some`, swap it in and then call `must_stop()` on the old value, which leaves reused aggregators running.
- Also `is_enabled()`, `must_stop(&self)` (also run on drop) and `file_path()`, which is already redacted. Go's nil `*Aggregators` is `Option<Aggregators>` at the caller.
- `Deduplicator::new(push_func, enable_windows, interval, drop_labels, alias)`, `push(&[TimeSeries])`, `must_stop()`. The interval must be positive.
- `Options` has Go's fields in snake_case: `dedup_interval` is a std Duration, `ignore_first_intervals` is i64.
- The app layer must pass an `alias` free of secrets, because it becomes the `url` metric label.
- The crate registers the flag `streamAggr.labelsCleanupWindow`, so do not register it again. All other streamAggr.* flags belong to the app.

Requests for esm-protocol: a public YAML node-level API for `IfExpression` and `RelabelConfig`. Today this crate re-emits sub-nodes as flow YAML and passes them to the byte parsers.

## impl:graphite
esm_graphite::graphite

Storage: netstorage implements `GraphiteStorage: esm_promql::promql::QueryStorage` with label_values, graphite_tags, graphite_tag_values, tag_value_suffixes, search_metric_names, delete_series and register_metric_names(&[MetricNameRow { labels, timestamp }]). Each keeps the sorting, regexp filtering (GraphiteTags/GraphiteTagValues, applyGraphiteRegexpFilter), error texts and tracing of the Go netstorage function of the same name. Render queries pass the path as a TagFilter with key `__graphite__`.

IMPORTANT for netstorage: graphite pulls series lazily. It calls search() and then run_parallel() on a thread of its own, and the SeriesFn callback BLOCKS until the consumer takes the series. run_parallel must therefore run callbacks on per-call threads, not on a shared bounded pool, or queries can deadlock. It must return the callback's error and stop (that is how unused searches are cancelled).

Handlers: render_handler, metrics_find_handler, metrics_expand_handler, metrics_index_handler, tags_del_series_handler, tags_tag_series_handler, tags_tag_multi_series_handler, tags_auto_complete_values_handler, tags_auto_complete_tags_handler, tags_find_series_handler, tags_handler all take (&Arc<dyn GraphiteStorage>, &Deadline, start_nanos, &mut ResponseWriter, &mut Request) -> anyhow::Result<()>; tag_values_handler also takes tag_name before the writer. functions_handler(w, r) and function_details_handler(name, w, r). The app creates the deadline with query_deadline(r, start_nanos) and must call Deadline::cancel on client disconnect.

App router (vmselect main.go, not part of this crate): path routing and the /graphite prefix, the vm_http_requests_total / vm_http_request_errors_total counters, the 'graphite tag registration has been disabled' response for /tags/tagSeries and /tags/tagMultiSeries, and errorf on handler errors. The vm_request_duration_seconds summaries are registered here.

Flags registered here: search.maxGraphiteSeries, search.maxGraphitePathExpressionLen, search.graphiteStorageStep, search.graphiteMaxPointsPerSeries, search.maxGraphiteTagKeys, search.maxGraphiteTagValues.

Small local helpers that may duplicate other crates: a RequestArgs adapter for esm_http::Request (graphite/request.rs), go_int, time.Parse layouts and calendar math (graphite/time.rs, uses libc::localtime_r in one unsafe block), QuoteMeta, and Regexp replacement expansion.

Workspace: esm-graphite now also depends on crossbeam-channel, inventory, libc, metricsql, rand, esm-protocol, plus dev-deps serde_json and xxhash-rust (the latter is unused and can be removed), all from [workspace.dependencies]; Cargo.lock changed.

## impl:hardening
- `esm_util::httperror::ErrorWithStatusCode { err: anyhow::Error, status_code }` is the one status error. esm-http and esm-protocol re-export it; esm-protocol's `err` was a String before.
- `esm_util::writeconcurrencylimiter` is the one limiter, re-exported as `esm_http::writeconcurrencylimiter` and `esm_protocol::writeconcurrencylimiter`.
- `Histogram::update_duration` and `Summary::update_duration` now expect a `clock::monotonic_nanos()` start. Update docs/API.md, which says now_nanos.
- New in esm-runtime: `redact::{url, query_values, is_secret_name, is_secret_header}`, `clock::coarse_secs`, `fscore::{HttpsFetcher, FetchFn}` (registered with `inventory::submit!`), `logger::{warnf_skipframes, errorf_skipframes, std_error_logger}`. `HttpServer`-style callers that warn on the caller's behalf should be `#[track_caller]`.
- New: `esm_util::bytesutil::index(haystack, needle)`.
- For the esm-promscrape owner: marshaled configs now mask secrets (inline TLS key, secret headers and params, URL credentials), so detect config changes by comparing parsed structs or raw file data, never masked YAML. `ProxyUrl`'s `Display` is redacted too.
- `Url::redacted()` also masks a username without a password and secret query parameters. promauth `Config`'s Display string holds `sha256:` digests in place of secrets.
- `promauth::yaml::mapping` and `fill` expand merge keys; `fill` may set a field more than once, and nested structs must be filled in place.
- esm-http has a new dev-dependency on esm-protocol (Cargo.lock changed).

## fix:streamaggr
New hidden public helper esm_streamaggr::testutil::cleanup_labels(). Every cleanup of the shared compressor in this crate must go through cleanup::cleanup_labels (not LC.cleanup()), otherwise cached label indexes become stale. Aggregators, Deduplicator, load_from_data and load_from_file keep their signatures.

## fix:graphite
No public API change: parse() is unchanged, and parse_nested and EvalConfig.depth are crate-internal. For the netstorage implementer: GraphiteStorage search() and SeriesSet::run_parallel() may now be called on the HTTP request thread (2 MiB stack) below up to 500 evaluation levels. 256 KiB of stack use in each is tested and fits, so keep them within that. Suggestion for esm-promql: if SeriesSet were Send, a search could run on the request thread and get its streaming thread only at first pull, which would make the hold-everything path much rarer.

## fix:hardening
New public items:
- esm_runtime::flagutil::redact_args(&[String]) -> Vec<String>; it was moved from esm-http pprof.
- esm_runtime::flagutil::shown_flag_value(name, value) -> Cow<str>; use it wherever a flag value is printed.
- esm_util::bytesutil::FastStringTransformer::transform_with(s, |&S| -> R): reads the cached result without an Arc clone. The closure runs under a shard lock and must not use the same transformer.

Behaviour changes:
- is_secret_flag is now always true for pushmetrics.url and pushmetrics.header.
- redact::url also masks secret parameters in fragments and in further URLs of a list.
- redact::is_secret_name and is_secret_header use one broader list (access/private key, signature, pass, pwd, auth, authentication, authorization, cookie, code, key and others).
- envflag::parse_flags registers the -secret.flags names before parsing.

Changed texts:
- OAuth2 errors say "Response: N bytes".
- Invalid flag or env values that get masked omit the parse reason.
- Logged request URIs also mask the `p` parameter.

docs/API.md was not edited, as it is outside my crates.

## esm-promscrape
APP LAYER (crate vm_promscrape)
- Startup: parse flags, then start_unmarshal_workers() from vm_protocol, then init(push_data). push_data is Arc<dyn Fn(Option<&esm_http::auth::Token>, &prompb::WriteRequest) + Send + Sync> and may be called concurrently.
- stop() on shutdown sends no stale markers. SIGHUP reload and -promscrape.configCheckInterval are handled inside.
- Also exported: check_config(), is_dry_run(), pending_scrape_configs(), write_config_data(&mut impl Write) for /config (secrets masked).
- HTTP handlers: write_human_readable_targets_status (/targets), write_service_discovery, write_api_v1_targets(w, state, scrape_pool), write_target_response (returns Result), write_target_relabel_debug, write_metric_relabel_debug(w, r, rw_global, rw_url_list).

FOR THE DISCOVERY AGENT (same crate)
- Add src/discovery/<name>.rs and `mod <name>;` in discovery/mod.rs, so test paths match the manifest.
- Implement discovery::SdConfig: get_labels(base_dir), to_yaml() with Go field order and secrets masked, eq_config() comparing secrets unmasked, and optionally must_start / must_stop. Kubernetes also implements get_scrape_work_objects() and receives a ScrapeWorkFunc in must_start.
- Register with inventory::submit!{ discovery::SdProvider { key, parse, check_interval } }, where key is one of discovery::SD_KEYS. Each provider owns its -promscrape.*SDCheckInterval flag. No core edits are needed.
- discoveryutil offers Client (get_api_response*, blocking variants, stop, context), Context (cancel, sleep, done), ConfigMap<V> keyed by the SD config's address (delete in must_stop), join_host_port, sanitize_label_name, add_tags_to_labels, is_ipv6_host, escape_ipv6_host, get_http_client and the test-only test_equal_labelss.
- yamlconv (crate-private) has put/text/plain/mask_secrets helpers for to_yaml.

DELIBERATE DEVIATIONS FROM GO (secrets)
- The default instance label drops URL userinfo, which changes the stored series for such targets.
- /targets, /service-discovery, /api/v1/targets, lastError, the endpoint and label searches, and logs use masked URLs and labels.
- /config masks inline TLS keys, URL userinfo, secret params and only known credential header names (Authorization, Proxy-Authorization, Cookie, X-Api-Key, X-Auth-Token, Api-Key, X-Vault-Token, X-Consul-Token, X-Amz-Security-Token). Other headers stay raw because the ported Go test pins `proxy_headers: 'My-Auth-Header: top-secret'`. STATUS item 3 asks for this to be recorded.
- Target ids come from a counter instead of the pointer address.

WORKSPACE
- Cargo.lock changed: esm-promscrape now uses inventory, libc, serde_json and xxhash-rust, with dev-dependencies base64, flate2, rustls, rustls-pemfile and tempfile, all from the workspace list.
- testdata/tls holds a copy of esm-http's test certificate and key for the TLS proxy tests.
No changes to the app-layer API of vm_promscrape.

Crate-internal changes:
- discovery::parse(kind, v, strict) takes the strictness flag, and config/parse.rs passes it.
- SdProvider and the SdConfig trait are unchanged.
- discoveryutil::{Sockets, dial_func} are now pub(crate).
- discoveryutil::ResponseCallback is now &dyn Fn(&mut Response), so Kuma can turn a 304 into a 200. This is a public type change.
- scraper::stop() also calls discovery::stop_all().

New modules in discovery/: common, lazy (blanket SdConfig impl with one client map per mechanism), watch (Consul and Nomad service watchers), raw (stoppable HTTP client), filter.

Dependencies: Cargo.toml and Cargo.lock now add base64, sha1 and serde to esm-promscrape, and move rustls and rustls-pemfile from dev-dependencies to dependencies (GCE JWT signing). All come from [workspace.dependencies].

Test data: kubeconfig fixtures are copied to crates/esm-promscrape/testdata/kubeconfig.
Changed in esm-promscrape: ConfigMap::get and ConfigMap::delete now take &ConfigKey (new type) instead of a usize address, and discovery::common::address is removed. New: Client::cancel(&Context), which cancels a context and interrupts its requests; Lazy::key(); discoveryutil/sockets.rs (dial_func and Sockets moved there); relabel_debug/html.rs; testdata/relabel_debug/*.html. write_metric_relabel_debug and write_target_relabel_debug keep their signatures and now serve HTML unless format=json.

Requests to other crates:
- esm-http: a configurable response-header size limit on Transport.
- esm-http: redact token_url and proxy_url in OAuth2 errors at the source.
- esm-protocol: quote highlighted label values as Go's quicktemplate %q does. The HTML renderer could also move there next to the JSON one.

## app layer
Crate vm_app_storage.

LIFECYCLE
- init(InitOptions { vmselect_max_concurrent_requests: isize, reset_cache_if_needed: ResetCacheFn, start_vmselect_server: Option<StartVmselectServer> }), then stop().
- storage() -> Arc<VMStorage>, debug_flush(), data_path(), vmselect_addr(), rpc_disable_compression().
- Call stop() after the HTTP servers have stopped. Storage calls made after stop() block forever.
- InitOptions has no max queue duration, so the server starter builds its own limits from -search.maxQueueDuration.
- The starter receives VmselectServerOptions { addr, api: VMStorageWithTenantID, disable_response_compression } and returns a stop closure, which stop() runs before closing the storage.
- esm-app-select can define the lib/vmselectapi API trait and implement it for VMStorageWithTenantID.

HTTP
- request_handler(&mut ResponseWriter, &mut Request) -> bool handles the storage paths.
- The vm_* storage metrics are registered by init().

INGESTION (insert layer)
- let mut ins = storage().rows_inserter()?; ins.add(labels, &[Sample { metric_group, timestamp, value }]).
- labels = esm_storage::storage::metric_name::marshal_metric_name_raw output without the metric group. Sample is re-exported by vm_app_storage.
- Use one inserter per request or chunk, and limit concurrent inserters to the CPU count.
- Also write_rows(&[MetricRow]), write_metadata(&[metricsmetadata::Row]) and is_read_only().
- Writes return ReadOnlyError, a std Error whose text matches Go's.

RESET CACHE CALLBACK
- ResetCacheFn = Arc<dyn Fn(i64 oldest_timestamp, &dyn Fn() -> String /* MetricRow text */) + Send + Sync>.
- It runs once per Inserter (on drop) or once per write_rows call.
- vm_promql's reset_rollup_result_cache_if_needed takes a slice of IngestedRow, so the binary needs a one-element adapter.

SEARCH (select layer)
- ctx is &dyn Fn() -> Result<()> + Sync.
- get_search(ctx, qt, sq) -> SearchGuard, which derefs to vm_storage Search; series_count() is Go's maxSeriesCount. It returns Err where Go returns a search holding the error.
- SearchGuard::into_hold() (or storage().hold()) returns a StorageHold that keeps the storage open while BlockRefs are read. Do not call other storage methods while holding it, or stop() can deadlock.
- init_search returns BlockIterator: next_block(ctx, &mut Vec<u8>) -> Result<bool>.
- Also search_metric_names, label_values, label_names, tag_value_suffixes, series_count, tsdb_status, delete_series, register_metric_names, metric_names_usage_stats, reset_metric_names_usage_stats and metadata_records.
- A limit of 0 means unset.

CARGO
- Cargo.lock changed: esm-app-storage gained libc, esm-mergeset and a tempfile dev-dependency, and dropped esm-protocol.

## app layer
Crate vm_app_select

STARTUP / SHUTDOWN
- After esm_app_storage::init(): empty <data_path>/tmp as Go does, call netstorage::init_tmp_blocks_dir("<data_path>/tmp"), then vm_promql's init_rollup_result_cache("<data_path>/cache/rollupResult").
- let ns = Arc::new(netstorage::NetStorage::new(esm_app_storage::storage())). It is Send + Sync and can be shared by all requests. Drop it and all results before or while stopping the HTTP servers, then call esm_app_storage::stop().
- ns.clone() coerces to Arc<dyn QueryStorage> and Arc<dyn GraphiteStorage> (for the esm-graphite handlers).

HANDLERS (esm_app_select::prometheus)
- let start = StartTime::now() per request. start.nanos is unix time (also usable for esm-graphite's query_deadline); start.monotonic_nanos is for durations.
- (&Arc<NetStorage>, &Tracer, StartTime, &mut ResponseWriter, &mut Request) -> anyhow::Result<()>: query_handler, query_range_handler.
- Same arguments, but &NetStorage: labels_handler, series_handler, tsdb_status_handler, metadata_handler. label_values_handler(ns, qt, start, label_name, w, r).
- (&NetStorage, StartTime, w, r): export_handler, export_csv_handler, export_native_handler, federate_handler, series_count_handler.
- delete_handler(ns, start, r): the router checks deleteAuthKey and CSRF, and sends 204 on success.
- query_stats_handler(w, r) -> Result; expand_with_exprs(w, r) and prettify_query(w, r) send everything themselves.
- The handlers create their own Deadline and cancel it on client disconnect. They finish the tracer on success; the router creates it with Tracer::new(get_bool(r, "trace"), path).

ERRORS
- Send with vm_http send_prometheus_error (the /api/v1 query, label, series, status and metadata APIs) or send_error (export, federate, delete, graphite), as main.go does. Errors of the query engine are already converted to vm_http's UserReadableError and ErrorWithStatusCode.
- prometheus::is_canceled(&err): if true, neither count nor log the request.
- prometheus::with_cancel(&mut r, &deadline, || ..) runs a closure and cancels the deadline if the client disconnects. The Request is lent to a watcher thread meanwhile, so the closure can't use it.

NETSTORAGE
- new_search_query(start, end, &[Vec<esm_promql::storage::TagFilter>], max_metrics) -> vm_storage SearchQuery.
- NetStorage: process_search_query -> Results (use Box::new(rss).run_parallel(&qt, &f) from vm_promql's SeriesSet), export_blocks(qt, sq, deadline, f(metric_name, &mut Block, worker_id)), label_names, label_values, search_metric_names (sorted, marshaled), tag_value_suffixes, tsdb_status, series_count, delete_series, metrics_metadata, metric_names_stats(limit, le: Option<u64>, pattern), reset_metric_names_stats. Label names and values are bytes. A limit of 0 means unset.
- Per-worker state for export_blocks needs NetStorage::max_export_workers() items; run_parallel uses worker ids below netstorage::max_workers().

FLAGS registered here: search.maxSamplesPerSeries, search.maxSamplesPerQuery, search.maxWorkersPerQuery, search.inmemoryBufSizeBytes, search.latencyOffset, search.maxLookback, search.maxStalenessInterval, search.setLookbackToStep, search.maxStepForPointsAdjustment, search.maxFederateSeries, search.maxExportSeries, search.maxTSDBStatusSeries, search.maxSeries, search.maxDeleteSeries, search.maxTSDBStatusTopNSeries, search.maxLabelsAPISeries, search.maxPointsPerTimeseries, search.ignoreExtraFiltersAtLabelsAPI.

CARGO: esm-app-select gained libc, xxhash-rust and dev-dependencies serde_json and tempfile. It dropped crossbeam-channel and esm-cache; add them back if the router needs them. Cargo.lock is up to date (checked with --locked).

## app layer
Crate vm_app_select. New public surface: init_secret_flags(), init(max_concurrent_requests: usize, max_queue_duration: Duration), request_handler(&mut ResponseWriter, &mut Request) -> bool, stop(), vmselectapi::{Api, BlockIterator, Context, ContextError, Limits, Server, start_vmselect_server}, stats::{metric_names_stats_handler, reset_metric_names_stats_handler}.

STARTUP ORDER
1. esm_app_select::init_secret_flags() before the flags are logged.
2. esm_app_storage::init(InitOptions { start_vmselect_server: Some(esm_app_select::vmselectapi::start_vmselect_server(max_concurrent, max_queue)), .. }).
3. esm_app_select::init(max_concurrent, max_queue). It empties <data>/tmp, initializes the tmp blocks dir, the rollup result cache, NetStorage, vmui config and the vmalert proxy. This replaces the previous agent's manual startup steps.

SHUTDOWN: stop the HTTP servers, then esm_app_select::stop(), then esm_app_storage::stop().

THE BINARY MUST
- declare -search.maxConcurrentRequests (default: 2x CPU cores, capped at 16) and -search.maxQueueDuration (10s); this crate does not declare them.
- call the HTTP handlers in the order of Go's app/victoria-metrics/main.go (vminsert, vmselect, vmstorage). As in Go, vmselect's request_handler puts unknown paths through the concurrency limiter and parses their form before returning false.
- still adapt vm_promql's reset_rollup_result_cache_if_needed to ResetCacheFn.

New flags here: deleteAuthKey, metricNamesStatsResetAuthKey, search.resetCacheAuthKey, search.logSlowQueryDuration, vmalert.proxyURL (secret), vmui.customDashboardsPath, vmui.defaultTimezone.

Changed: NetStorage::metric_names_stats now takes le: i64 (negative means no filtering) instead of Option<u64>.

CARGO: esm-app-select gained crossbeam-channel, and serde_json moved from dev-dependencies to dependencies. Cargo.lock changed by one line and builds with --locked. The vmui files are copied to crates/esm-app-select/esmui (15 files, identical to the Go tree).

docs/API.md was not edited.

## app layer
Crate `esm_app_insert`.

**Startup and shutdown**
- Order: `esm_app_storage::init`, then `common::start_ingestion_rate_limiter(-maxIngestionRate)`, then `esm_app_insert::init(InitOptions { start_promscrape })`.
- Shutdown: stop the HTTP server, then `common::stop_ingestion_rate_limiter()`, then `esm_app_insert::stop()`, then `esm_app_storage::stop()`.
- `-maxIngestionRate` is not registered here; the binary owns it.
- `init` starts the protoparser unmarshal workers, decode options, relabeling, stream aggregation, ingest servers and label limits.

**HTTP**
- `request_handler(w, r) -> bool` covers Go's vminsert routes. Call it before select and storage, as in Go.
- `main` still owns `/` and the authKey-protected path list, which includes `/config`, `/api/v1/status/config` and `/-/reload`.

**Dry run**
- `relabel::check_relabel_config()` and `common::check_stream_aggr_config()`.

**Promscrape**
- `StartPromscrape = Box<dyn FnOnce() -> Arc<dyn Promscrape>>`.
- The `Promscrape` trait provides the pending config count, the targets, service discovery, API targets, target response and config pages, and `stop()`.
- The scraper must push to `esm_app_insert::prompush::push(&prompb::WriteRequest)`.
- With no scraper wired, `/targets`, `/service-discovery`, `/api/v1/targets` and `/target_response` return false (unsupported path). `/ready`, `/config` and `/-/reload` still work.

**Deliberate differences from Go**
- With `-influxSkipMeasurement` and `-influxSkipSingleField`, a line that has no labels and no metric name is skipped. Go panics on it.
- Series with a label longer than 65535 bytes are dropped with a warning on paths where Go does not check limits (zabbix, aggregation output).
- `-relabelConfig` and `-streamAggr.config` URLs are redacted in messages.

**Cargo**
- `esm-app-insert` gained a `tempfile` dev-dependency.
- Commit 107d4db's Cargo.lock also carried esm-app-select's then-uncommitted dependency changes; that crate has since been committed in 23d069d.
- `docs/API.md` was not edited.

## app layer
BINARY (crates/esmetrics)
- Startup order: envflag::parse(USAGE), init_secret_flags of pushmetrics and vm_app_select, buildinfo::init, logger::init, esm_app_storage::init, unclean-shutdown marker, esm_app_select::init, rate limiter, esm_app_insert::init, self-scraper, httpserver::serve, pushmetrics::init.
- Shutdown: pushmetrics, self-scraper, HTTP, rate limiter, vm_app_insert, vm_app_select, vm_app_storage, marker. Select stops before storage (Go does the reverse), because it holds references to the storage.
- The version is 'victoria-metrics-esmetrics-0.1.0-tags-v1.159.0' unless VM_BUILD_VERSION is set at build time.

PLUGGING IN PROMSCRAPE
- Edit only src/promscrape.rs: is_dry_run(), check_config() and starter() -> Option<StartPromscrape>. Add esm-promscrape to the crate's Cargo.toml. It must register the -promscrape.* flags itself.

CHANGES OUTSIDE crates/esmetrics
- esm-runtime:
  - envflag::parse now takes the usage text. Help and flag errors go to stdout with Go's exit codes and texts.
  - flagutil::usage returns a String.
  - -version prints to stdout.
  - usize flags show as 'int' in -help, and the two logger limits are usize now.
- esm-http: new public netutil::{listen_udp, shutdown_fd, shutdown_write}, TcpListener::shutdown and Accepted::peer_addr.
- esm-protocol:
  - It now depends on esm-http. esm-http still dev-depends on esm-protocol, for an integration test only.
  - ingestserver uses netutil listeners, which was blocking: apptest waits for Go's 'started TCP ...' log lines. This also adds the proxy protocol, -enableTCP6 and the vm_tcplistener_* metrics.
  - The OpenTSDB HTTP server now checks -httpAuth.*, which it skipped before, and waits up to 5 s for active requests on stop.
  - New signatures: {graphite,influx}::must_start(addr, use_proxy_protocol, handler), opentsdb::must_start(addr, use_proxy_protocol, &telnet, http), opentsdbhttp::must_start(addr, use_proxy_protocol, handler). local_addr() returns SocketAddr, and udp_local_addr() is new.
  - ConnsMap::new returns an Arc. add(fd, peer) returns an Option<ConnGuard>, which must be dropped before the socket closes; delete() is gone.
- esm-app-insert: the four *.useProxyProtocol flags work instead of failing at startup.
- esm-app-select:
  - vmselectapi uses the new ConnsMap.
  - A lone query thread processes the last worker's queue first, to match Go's usual first series. I updated the Rust-only test that pinned the old order.
  - Small query responses are sent with Content-Length instead of chunked.
  - The -search.maxWorkersPerQuery default is computed, so -help and /metrics match Go.

CARGO
- Cargo.lock changed for esm-protocol and victoria-metrics only. No new external crates.

TOOLS
- tools/apptest.sh <binary> [regexp]: creates the Go copy and builds the helper apps on first use, prints one line per test, and keeps logs in `apptest-copy.out` in the directory which `tools/upstream.py home` prints. VMAGENT_PATH, VMAUTH_PATH, VMCTL_PATH, VMBACKUP_PATH and VMRESTORE_PATH replace the Go builds of these apps. TestLegacy* needs the releases v1.132.0 and v1.157.0 in ~/esmetrics-ref/release.
- tools/compare_responses.py --rust <binary> [--go <binary>] [--work DIR] [--skip-tsbs] [--keep]: takes about a minute. Pass the Go binary as --rust to check the masks.

docs/API.md and docs/STATUS.md were not edited.

## vmauth, esm-auth-lib
CRATES
- `esm_auth_lib::jwt`: `Token::parse(src, enforce_auth_prefix)`, `pool.verify(&token)` with `VerifierPool::new(&[PublicKey])` or `parse_jwks(&[u8])`, `parse_key(pem)`, `Claim::new(key, regex)`, `token.match_claims(&[Claim])`. ES512 is implemented here (`curve.rs`), the other algorithms by the crypto provider of TLS.
- `esm_auth_lib::certwatcher::{SslConfig::new(ca, cert, key), run(&sc, &stop, on_update)}`. As in Go, no app uses it yet.
- `vmauth::vmauth`: `main()`. The `Gateway` takes `Options` instead of reading flags, so tests can run several with different settings.

CHANGES IN SHARED CRATES
- esm-util: `fastjson`, `fastfloat`, `stringsutil::quote_bytes` and `slicesutil::recycle_vec` moved here from esm-protocol, which re-exports them. `timeutil::parse_go_duration` (Go's `time.ParseDuration`) moved here from esm-streamaggr. New: `timeutil::wait_or_stop(d, &stop)`, which follows the fake clock.
- esm-http client: `Request::{body_stream: Option<BodyStream>, cancel: Option<Canceler>}`, `Client::check_redirect`, `Transport::max_idle_conns`. A response which arrives before the whole body is sent ends the upload.
- esm-http server: `Request::{canceler(), limit_body_reads(deadline)}`, `cookie::{get, SetCookie}`, `Headers::iter_bytes`. `ResponseWriter` keeps a `Content-Length` set by the handler and closes the connection if the body is shorter. `redacted_url(&url)` and `is_secret_param` mask URLs in messages like `get_request_uri` does, and `mask_request_uri(&str)` does it for the text of a URL. Requests with an invalid `Host` get status 400. As in Go, a flushed response of unknown length is compressed even if it is small so far.

## vmagent
CRATE
- `vmagent` is a library plus a thin `main.rs`. It doesn't link esm-app-insert, which registers the same flags with other texts and defaults; it shares the parsers and ingest servers of esm-protocol, esm-promscrape, esm-streamaggr and relabeling.
- `persistentqueue` and `mdx` are modules of this crate, since their flags and metrics must not appear in other programs.

CHANGES IN SHARED CRATES
- esm-http: `Transport::tls_handshake_timeout` (zero means no limit), for the proxy as well as for the destination. An early end of a response is an `io::Error` of the kind `UnexpectedEof`, and a passed deadline one of the kind `TimedOut`. `httpserver::{error_logger, serve_static}`. `tenantmetrics::CounterMap`: counters per tenant.
- esm-protocol: `prompb::marshal_write_request`, `goyaml::Value` (prints like yaml.v2), `gotime::parse_millis`, `firehose::write_success_response`, `promrelabel::fix_prom_compatible_naming`, and `HttpRequest::headers` of the OpenTSDB HTTP server.
- esm-storage: `storage::native_block::NativeBlock::decode`, moved from esm-app-insert.
- esm-util: `consistenthash::ConsistentHash::new(&nodes, seed).get_node_idx(hash, &excluded)`.

## esm-backup, vmbackup, vmrestore
CRATES
- `esm_backup::actions::{Backup, Restore, RemoteBackupCopy}` with `run`, and `new_remote_fs(..)` for `fs://`, `s3://`, `gs://` and `azblob://` URLs. `common::{OriginFs, RemoteFs, Part}`; the implementations are `fsremote`, `s3remote`, `gcsremote`, `azremote` and `fsnil`. `fslocal::Fs` is the data directory.
- `esm_backup::Context`: cancellation like Go's `context.Context`. It shuts down the sockets of running requests.
- `esm_backup::snapshot::{create, delete}` call the snapshot API of the server.

CHANGES IN SHARED CRATES
- esm-util: `snapshotutil`, `backupnames` and the calendar helpers of `timeutil` moved here from esm-storage, which re-exports the first two.
- esm-http: `awsapi::{SigningCredentials, sign_all_headers}`, a general signer for AWS signature v4.

## esm-alert, vmalert-tool, esm-gotemplate, esm-logsql
CRATES
- `esm-alert`: the library and the binary `vmalert`. `config`, `datasource`, `notifier`, `remoteread`, `remotewrite`, `rule`, `templates` follow the Go packages, `vmalert` is the application. `datasource::faker::FakeQuerier` is for tests.
- `vmalert-tool`: `unittest` runs the rules against a storage in the same process.
- `esm-gotemplate`: the part of `text/template` and `html/template` which vmalert uses, with Go's `time.Time` and `time.Duration`.
- `esm-logsql`: the LogsQL parser for rules of the type `vlogs`.

CHANGES IN SHARED CRATES
- esm-util: `contextutil::Context`, cancellation like Go's with children and `after_cancel` hooks. `formatutil::humanize_bytes`.
- esm-http client: `Request::context` interrupts dialing, the handshake and the exchange at once. `Request::cancel` is for proxies: it watches the connection of a client, and doesn't interrupt dialing. esm-backup has its own `Context` with sockets.
- esm-http: `promauth::yaml::{parse_documents, lenient_mapping}` read YAML like `yaml.Unmarshal`, `parse` like `UnmarshalStrict`.
- esm-runtime: `gofmt::format_float` is `strconv.FormatFloat`.
- esm-promscrape: `relabel_configs`, `discovery::{parse_config, check_interval}` for `-notifier.config`. esm-protocol: `promrelabel::expand`.

## vmctl
CRATE
- A binary without a library. `cli` is the part of urfave/cli which vmctl uses, `pb` and `barpool` are the progress bars, `tsdb` reads Prometheus blocks (index, chunks, tombstones) and `thanos` adds aggregated chunks. The processors of the modes are in `vmctl/`.
- `testdata/generate` has the programs which wrote the test data: `main.go` runs in the Go tree, `cli_golden.py` calls the official binary.

CHANGES IN SHARED CRATES
- esm-backup: `crc32c(data)`. esm-runtime: `procutil::wait_for_interrupt()`, which leaves SIGHUP alone and ignores further signals.

TOOLS
- tools/compare_esmctl.py <Go binary> <Rust binary> [filter]: runs both against fake servers, and compares output, exit codes, state files and requests.

## esm-alloc
- The global allocator (jemalloc) and its options, for every program: linking the crate is enough. It must not be linked into libraries, since some tests have their own allocator.
- `heap_profile(wait)`: starts the sampling if it isn't active yet, calls `wait`, and returns a gzipped profile for pprof with the names from the symbol table of the program. Programs pass it to `esm_http::httpserver::set_heap_profiler`; without it `/debug/pprof/heap` returns 404.

## Programs which link more than they use
The crates are bigger than the Go packages. So that a program shows only the flags and metrics of its Go original:
- `flagutil::exclude_flags(|name| ..)` before `envflag::parse` removes flags, and `metrics::exclude_metrics(|series| ..)` hides metrics by their name with the labels. There is one call of each per program.
- Some metrics are registered only by programs which call `metricsql::register_regexp_cache_metrics()` or `esm_http::netutil::register_rejected_conns_metrics()`. The latter don't exist in Go; other programs show them after the first rejected connection.

## esm-rpc, vmstorage (cluster)
PACKAGES
- esm-rpc and vmstorage depend on esm-storage-cluster under the name `esm_storage` (`esm-storage = { package = "esm-storage-cluster", .. }`), so shared files compile unchanged. Never add esm-storage, esm-app-storage, esm-app-select or esm-app-insert to a cluster program: they link the other storage. Check with `cargo tree -e all -p <program>`.
- esm-rpc: consts, protoparser::clusternative::stream, vminsertapi, vmselectapi. The latter are the files of esm-app-select/src/vmselectapi.
- vmstorage compiles flags.rs, metrics.rs, open.rs, request_handler.rs, time_format.rs and vmstorage/ of esm-app-storage. Its own product_flags.rs, write.rs and routes.rs stand in for the single-node ones.
- A file loaded through #[path] looks for its submodules next to itself, so shared modules with submodules must be `<name>/mod.rs`.

VMINSERTAPI
- Server::new(addr, connection_timeout, listener_name, Arc<dyn Api>)?, local_addr(), must_stop(). There is no TLS argument, since the open-source programs never pass one. Stop the unmarshal workers after must_stop() and before closing the storage: blocks are acknowledged before they are processed.
- Api: write_rows(&[MetricRowRef]), write_metadata(&[Row]), is_read_only(). Return esm_storage::storage::ReadOnlyError for a read-only storage.
- Client: send_rpc_request_to_conn(&bc, METRIC_ROWS_RPC_CALL.versioned_name, buf, level) and send_to_conn(&bc, buf) if bc.is_legacy. Look for ReadOnlyError and RpcNotSupportedError with err.is::<..>(). The rows are written with marshal_metric_row and Row::marshal_to.

CHANGED
- vm_storage: MetricRowRef borrows its name; Storage::add_row_refs. unmarshal_metric_rows and metricsmetadata::unmarshal_rows take src: &mut &[u8] and leave the rest there, also on error.
- esm_app_storage::VMStorage: tag_value_suffixes and series_count take a Tenant, metric_names_usage_stats and metadata_records an Option<Tenant> (None = all the tenants). VMStorageWithTenantID::init_search returns TenantBlockIterator. start_vmselect_server moved from esm_app_select::vmselectapi to vm_app_select.
- esm_http::handshake::Conn has separate set_read_deadline and set_write_deadline; &BufferedConn implements Read and Write; read_full, is_eof and Func are public. SocketConn can be read and written by two threads at once, as needed for the cancel marker of vmselect.

NEW
- esm_http::netutil::{ConnPool, TcpDialer, init_concurrent_dial_limit, parse_group_addr}. ConnPool::get and dial take a cancel check instead of a context. put() a connection only if it is healthy, else close() it.
- esm_runtime::memory::Limiter. esm_http::tenantmetrics::CounterMap.

TOOLS
- tools/cluster_compat.py <dir of the official cluster binaries> <Rust vmstorage> compares the responses of the official vminsert and vmselect with both kinds of vmstorage.
- Go's cluster apptests: tools/apptest.sh <dir with vmstorage, vminsert, vmselect and victoria-metrics>. VMSTORAGE_PATH, VMINSERT_PATH, VMSELECT_PATH and VMSINGLE_PATH replace single programs. TestClusterTenantsToTenantsVmctlNativeProtocol fails with the official binaries: it waits 2 s for data which a repeated search with the same filter finds only after 10 s. It passes with the Rust vminsert, which answers a native import after the storage nodes have the rows.
- tools/mixed_cluster.py <dir of the official cluster binaries> <dir of the Rust ones> runs clusters of both kinds of programs in every combination, with one and two levels, several tenants, replication and a dying node. ONLY=<regexp> selects some of them.

## vminsert (cluster)
PACKAGES
- vminsert compiles the handlers, relabel.rs, request.rs, responses.rs, servers.rs and common/{insert_rows,sort_labels}.rs of esm-app-insert, and common/tenant_labels.rs of vmstorage. Its own common/{insert_ctx,metrics,metadata}.rs, opentsdbhttp.rs, relabel_reload.rs, routes.rs, node.rs and flags.rs have the same names and interfaces as, or stand in for, the single-node ones. netstorage/ and clusternative.rs exist only there.
- A handler takes `at: At`, the tenant of the request: a type without a size in esm-app-insert, `Option<Token>` in vminsert, where None means that the labels give the tenant. It writes to `Target::current()` with `InsertCtx::new(&target, &relabel, at)` and ends with `ctx.finish(&METRICS, rows)`, which counts the rows, too. A new handler works in both programs.

CHOICE OF THE NODE
- All the vminsert nodes, Go or Rust, must send a series to the same vmstorage. Go hashes the tenant and the labels in the order of the request, and the order of its calls matters: remote write and OpenTelemetry hash the name `__name__`, all the other protocols hash an empty name. Use `write_series_with_original_names` for the first ones only.
- The nodes are sorted and hashed by the addresses at -storageNode, without the default port.

DIFFERENCES FROM GO
- A series whose name is bigger than the buffer of a node, or has a label longer than 65535 bytes, is dropped with a warning. Go panics. With -maxConcurrentInserts=1 the buffer of a request is limited to the one of a node, where Go panics, too.
- Waiting for free nodes ends on a graceful shutdown in every case.

CHANGED
- vm_app_insert: check_relabel_config is at the root; relabel is private.
- vm_storage: the text of ReadOnlyError is in tenant.rs. In the cluster version it is a part of the protocol.
- NEW: writeconcurrencylimiter::get_max_concurrent_inserts, esm_http::httpserver::parse_tenant_path (ParsePath with the texts of the cluster version).

TOOLS
- tools/esinsert_compat.py <dir of the official cluster binaries> <Rust vminsert> [dir with a legacy vmstorage-prod] sends the same requests through both vminsert programs to three official vmstorage nodes, and compares the responses, the metrics and the contents of every node. ONLY=<scenario> runs one scenario.

## vmselect (cluster)
PACKAGES
- esm-promql-cluster and esm-graphite-cluster compile the files of esm-promql and esm-graphite over esm-storage-cluster. vmselect names them vm_promql and vm_graphite, so shared files compile unchanged.
- vmselect compiles from esm-app-select: metric.rs, prometheus/, stats.rs, vmalertproxy.rs, vmui/, router/{dynamic,graphite,limiter,simple}.rs, netstorage/{decode_timestamps,found_series,graphite,max_workers,results,sort_blocks,tmp_blocks_file}.rs. Its own product.rs, router/{mod,static_routes,counters}.rs and the rest of netstorage/ stand in for the single-node ones.
- product.rs of esm-promql: Tenant, QueryTenants (Single or Multi in the cluster), QueryOwner, PartialResponse, CACHE_TIMESTAMP_OFFSET, the shares of memory for caches. All of them are empty types or constants in the single-node version.

CHANGED
- vm_promql: EvalConfig::new(tenants) instead of Default; it has the fields tenants and partial. SearchQuery::new(tenants, ..). QueryStorage::search(qt, sq, deadline, &PartialResponse). An implementation must call set() if data is missing, and the engine doesn't cache the results then.
- vm_graphite: GraphiteStorage has tenants() and partial().
- vm_http: Token::new and new_possible_multitenant report the token in their errors, like the cluster version; parse and parse_possible_multitenant don't, like the single-node version, which vmagent and the scraper follow. ConnPool returns Go's texts of dial errors. parse_tenant_path and parse_path_and_headers return Path.
- esm_util::timeutil::{start_of_day, end_of_day}. esm_rpc::vmselectapi::Context::time_left is public.

NETSTORAGE
- StorageNodes: the nodes, one per process. NetStorage::new(nodes, at, deny_partial_response): the handle of a request; at = None stands for all the tenants.
- StorageNodes::request(ctx, qt, f) runs f for every node. collect_all needs all of them, collect applies the replication factors and returns whether the response is partial. Dropping the request tells the remaining nodes to stop.
- Never allocate for a count or a size received from a node before its data has arrived. RawBlock::parse checks the headers of blocks, since marshaling a block with a wrong one panics.
- A repeated search starts with BlockHandler::restart, which must forget the received blocks.
- clusternative::new_vmselect_server(addr, nodes) serves other vmselect nodes. Partial responses are always denied there, as the protocol can't mark them.

TOOLS
- tools/esselect_compat.py <dir of the official cluster binaries> <Rust vmselect> [new work dir] compares about 5300 responses of the official and the Rust vmselect.
- crates/esselect/tests/node.rs runs the binary with a fake vmstorage which sends broken responses. VMSELECT_PATH=<release binary> checks that nothing aborts there.
