# Crate API notes for porting agents (written by the crate authors)

## vm-runtime, vm-fs
The existing API (flag!, counter!, infof! and the other log macros, clock, metrics::get_or_create_counter, register_gauge, write_prometheus) keeps its signatures. Behaviour changes: repeated flags now follow Go (last value wins, arrays append), and counter! metrics are now exported at 0 before first use.

STARTUP ORDER: envflag::parse() -> buildinfo::init() -> logger::init(). Do not read any flag before parse(), because Flag::get freezes the value and a later set fails. memory::allowed() and filestream buffers read memory flags on first use.

FLAGS: flag!(X: T, name, default, description [, hint = "2x CPU cores"]). Pass Go's raw description; array, Bytes, duration and Password types append Go's suffix text themselves. Value types in vm_runtime::flagutil: ArrayString, ArrayBool, ArrayInt::new(def), ArrayDuration::new(def), ArrayBytes::new(def), Bytes::new(def) (field .n), DictInt::new(def), RetentionDuration::new("1M"), ExtendedDuration::new("0"), Password::new("flagName") (read with .get_password()). Int array and dict values are i64. Also flagutil::{usage, print_defaults, write_flags (for /flags), register_secret_flag, is_secret_flag, parse_bytes, parse_json_map}.

LOGGING: logger::with_throttler(name, dur).warnf(format_args!(..)) / .errorf(..). Logger settings apply only after logger::init.

QUERY TRACER: Tracer::new(enabled, format_args!(..)), then new_child, printf, donef (all take format_args!), done, add_json(&[u8]), to_json(), to_string(). Methods take &self; Tracer is Clone and Send.

METRICS: vm_runtime::metrics::{Set, register_set, unregister_set, new_/get_or_create_ counter, float_counter, gauge, histogram, summary(_ext), Fast (valyala histogram), write_process_metrics, expose_metadata, validate_metric}. Histogram/Summary::update_duration takes a start from clock::now_nanos(). float_counter! is new. For package-level metrics that must show at 0, use inventory::submit!{ metrics::Init(|| ..) }. appmetrics::write_prometheus_metrics(&mut String) is the /metrics page.

OTHER: cgroup::available_cpus() stands in for GOMAXPROCS. memory::{allowed, remaining}() return usize. ratelimiter::RateLimiter::new(limit, Arc<Counter>, crossbeam Receiver<()>). procutil::{wait_for_sigterm, new_sighup_chan, self_sighup}. syncwg::WaitGroup::{add, done, wait, wait_and_block}. envtemplate::{replace_string, lookup_env}. gofmt has Go's %g, %.3e, %q, Unquote and Duration.String. metricsql's PositiveDurationValue is duplicated privately in flagutil/duration.rs.

VM-FS: vm_fs::fs::{must_sync_path, must_sync_path_and_parent_dir, must_write_sync, must_write_atomic, is_temporary_file_name, must_mkdir_*, must_read_dir, must_remove_dir, must_stop_dir_remover, is_partially_removed_dir, must_hard_link_files, must_symlink_relative, must_copy_*, must_create_flock_file (keep the File alive), must_get_free_space, register_path_fs_metrics, must_read_data, must_write_data, ReaderAt::open(path), MustReadAtCloser::must_read_at(&mut buf, off: u64), ParallelReaderAtOpener, must_close_parallel}. vm_fs::fs::fscore re-exports vm_runtime::fscore.

vm_fs::filestream::{Reader::must_open/open_at, Writer::must_create/open_at, traits ReadCloser and WriteCloser, ParallelFileCreator, ParallelFileOpener, ParallelStreamWriter}. Close is RAII: dropping a Writer flushes and fsyncs, and must_close(self) is an explicit drop. In-memory parts (Go's ByteBuffer or chunkedbuffer) still need impls of ReadCloser, WriteCloser and MustReadAtCloser, added by whoever owns those types or in vm-fs.

After review:
- logger::log(level, file, line, format, args): new `format: &str` parameter. The infof!/warnf!/errorf!/fatalf!/panicf! syntax is unchanged; the first argument must be a format string literal (or concat!).
- LogThrottler::errorf and warnf now take (format, args). Use the new macros throttled_errorf!(lt, "...", ..) and throttled_warnf!(lt, "...", ..). Other branches that call lt.errorf(format_args!(..)) will need this change when merged.
- clock::monotonic_nanos() is new; use it for deadlines and elapsed time. FakeClock::step_wall(nanos) steps only the wall clock. clock::sleep now counts its deadline on the monotonic clock.
- gofmt::Quoted(&str) is new: use it (or {:?}) for %q arguments in log messages, not gofmt::quote.
- vm_fs filestream::Writer fails permanently after its first write error, and must_close/drop then panics, as in Go.
- envtemplate::replace_bytes now preserves non-UTF-8 bytes; public signatures there are unchanged.

## vm-util, vm-cache
regexutil
- The task suggested regex-syntax for simplification, but the Go tables assert Go's regexp/syntax parse tree and string forms, which regex-syntax cannot produce. So Go's parser, printer and simplifier are ported in regexutil::syntax (parse, Regexp, Op, flags). regex-syntax supplies the Unicode tables; matching runs on the regex crate.
- API: Regex::new / PromRegex::new -> Result, match_string(&str), Display; Regex::get_literals; compile(expr) -> CompiledRegex::is_match (use it instead of Regex::new from the regex crate wherever Go semantics matter); simplify_regex / simplify_prom_regex -> (String, String); get_or_values_regex / get_or_values_prom_regex -> Vec<String> (empty = Go nil); remove_start_end_anchors.
- Matching takes &str only; callers holding non-UTF-8 label bytes must convert first.

vm-util
- bytesutil: intern_string, intern_bytes (lossy UTF-8), itoa and FastStringTransformer::transform return Arc<str>. FastStringMatcher::matches. ByteBuffer { b: Vec<u8> }, read_from, write_to, new_reader; ByteBufferPool. resize_* take &mut Vec<u8> and zero new bytes.
- pool::Pool<T> (bounded; get, get_or, put). slicesutil::{extend_capacity, set_length, Buffer, BufferPool}. leveledbytebufferpool::{get, put}. chunkedbuffer::{get, put, Buffer}; Buffer::write_to returns (bytes_written, io::Result<()>).
- uint64set::Set: add, add_multi, has, del, len, union, union_may_own(a: Set) (consumes its argument), intersect, subtract, for_each, append_to(&self, &mut Vec<u64>), marshal, unmarshal, size_bytes, Clone, PartialEq. Go's nil set is Set::default().
- timeutil: parse_duration returns i64 nanoseconds (may be negative); parse_time_at returns i64 nanoseconds; parse_time_msec; try_parse_unix_timestamp -> Option<i64>; add_jitter_to_duration; BackoffTimer::wait(&Receiver<()>); get_local_timezone_offset_nsecs.
- atomicutil::{CachePadded, Uint64, Slice<T>}. Slice::get returns an Arc and takes a read lock, so keep the handle per worker. bloomfilter::Limiter::add also takes a read lock.
- stringsutil: json_string, append_json_string, less_natural, limit_string_len, append_lowercase(&mut Vec<u8>, &str). Also bufferedwriter::get(w), ioutil::{get_first_byte_reader, get_limited_reader}, timerpool::{get, put}, fasttime::{unix_timestamp, unix_date, unix_hour}.

vm-cache
- fastcache::Cache: new, set, get(&mut Vec<u8>, k) (appends), has_get, has, del, set_big, get_big, reset, update_stats(&mut Stats), save_to_file[_concurrent], load_from_file[_max_bytes|_or_new]. Big-value stats are in Stats::big.
- workingsetcache::Cache: new, load, get, has, set, get_big, set_big, must_save, stop(&self) (also on drop), reset, mode() -> u32, update_stats. run_due_tasks and generations are #[doc(hidden)] test hooks standing in for synctest.Wait.
- lrucache::Cache<E: Entry> and blockcache::Cache<B: Block> store and return Arc values. blockcache::Key { part: u64, offset: u64 }: part must be a unique id per part (for example its address).

Local copies for the owning crates to reconcile
- metricsql.DurationValue (vm_util::timeutil), the netutil trivial-network-error check (bufferedwriter), the cgroup CPU count (vm_cache::available_cpus via std::thread::available_parallelism, which may round a fractional quota differently from Go), and fs exists/remove-dir via std::fs instead of vm-fs.

Flags registered with Go names: internStringMaxLen, internStringDisableCache, internStringCacheExpireDuration, blockcache.missesBeforeCaching, prevCacheRemovalPercent, cacheExpireDuration.

After review:
Changes that affect later crates:
- bytesutil::intern_bytes now returns Arc<[u8]> and keeps the bytes. It uses its own map, so a value interned through both intern_bytes and intern_string is stored twice. intern_string and itoa still return Arc<str>.
- FastStringMatcher<S = str> and FastStringTransformer<S = str> are generic. Use ::<[u8]> for values that may not be UTF-8; matches takes &S and transform returns Arc<S>. FastStringMatcher::new now needs the closure argument annotated (|s: &str| or |s: &[u8]|), because a default type parameter does not drive inference. One existing test closure got that annotation; its assertions are unchanged.
- Regex::match_string, PromRegex::match_string and CompiledRegex::is_match accept impl AsRef<[u8]>, so &str callers are unchanged. Expressions are still &str.
- bytesutil::to_unsafe_string is still lossy (from_utf8_lossy). Do not use it on label values that must stay distinct.
- Regex::new and PromRegex::new validate by parsing only. A pattern the Go parser accepts is no longer rejected for compiled size.
- Literal substring search uses libc::memmem through one unsafe block with a SAFETY comment. No new dependencies.

## vm-encoding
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
- vm-encoding no longer lists vm-util as a dependency, so Cargo.lock changed by one line.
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
- New crate dependencies: vm-runtime (metrics) and parking_lot.

After review:
Breaking changes, with no other crate depending on metricsql yet:
- `StringExpr.s`, `LabelFilter.value` and `LabelFilter.label` are now `Vec<u8>`.
- `StringExpr::new` takes `impl Into<Vec<u8>>`, so `&str` and `String` still work.
- `compile_regexp` and `compile_regexp_anchored` still take `&str`.

For consumers: label names and values may be invalid UTF-8. To match such input the way Go's regexp does, convert each invalid byte to one U+FFFD first. `String::from_utf8_lossy` is not the same, because it can merge several bytes into one replacement character.
