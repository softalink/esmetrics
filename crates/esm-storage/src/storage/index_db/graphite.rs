//! Searches for the Graphite API.
use std::collections::HashMap;
use std::rc::Rc;

use anyhow::{Context, Result, bail, ensure};
use esm_runtime::panicf;
use esm_runtime::querytracer::Tracer;
use esm_util::regexutil::{self, CompiledRegex};

use super::filters::Span;
use super::labels::{StringSet, merge_sets};
use super::per_day::search_per_day;
use super::row::TagRow;
use super::search::{Buffers, PaceLimiter, marshal_common_prefix_for_date, set_key, tag_ns_prefix};
use super::{IndexDb, IndexSearch};
use crate::storage::index_key::{marshal_tag_value, marshal_tag_value_no_trailing_tag_separator, unescape_tag_value};
use crate::storage::partition::{CancelCheck, PartitionIndex};
use crate::storage::quote::quote_bytes;
use crate::storage::tag_filters::quote_meta;
use crate::storage::time::{GLOBAL_INDEX_DATE, GLOBAL_INDEX_TIME_RANGE, TimeRange};
use crate::tenant::Tenant;

/// Limits the recursion for queries from users. Goroutines have big growing stacks, while threads haven't.
const MAX_NESTING: usize = 500;

impl IndexDb {
    /// Returns all the tag value suffixes for the given `tag_key` and `tag_value_prefix` on the given `tr`.
    ///
    /// This allows implementing <https://graphite-api.readthedocs.io/en/latest/api.html#metrics-find> or similar APIs.
    ///
    /// If it returns `max_suffixes` suffixes, then it is likely more than `max_suffixes` suffixes is found.
    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub fn search_tag_value_suffixes(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        tr: TimeRange,
        tag_key: &[u8],
        tag_value_prefix: &[u8],
        delimiter: u8,
        max_suffixes: usize,
    ) -> Result<StringSet> {
        let qt = Span::new(
            qt,
            format_args!(
                "search tag value suffixes: timeRange={tr}, tagKey={}, tagValuePrefix={}, delimiter={}, maxTagValueSuffixes={max_suffixes}",
                quote_bytes(tag_key),
                quote_bytes(tag_value_prefix),
                char::from(delimiter)
            ),
        );
        let Some(tr) = self.adjust_time_range(&qt, tenant, tr) else { return Ok(StringSet::new()) };
        let suffixes = self
            .tag_value_suffixes(ctx, tenant, tr, tag_key, tag_value_prefix, delimiter, max_suffixes)
            .map_err(|e| self.wrap_error("search tag value suffixes", e))?;
        qt.printf(format_args!("found {} tag value suffixes", suffixes.len()));
        Ok(suffixes)
    }

    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    fn tag_value_suffixes(
        &self,
        ctx: CancelCheck<'_>,
        tenant: Tenant,
        tr: TimeRange,
        tag_key: &[u8],
        tag_value_prefix: &[u8],
        delimiter: u8,
        max_suffixes: usize,
    ) -> Result<StringSet> {
        // Do not skip empty suffixes, since they may represent leaf tag values.
        let search = |date| {
            self.index_search(tenant).scan_tag_value_suffixes(
                ctx,
                date,
                tag_key,
                tag_value_prefix,
                delimiter,
                max_suffixes,
            )
        };
        if tr == GLOBAL_INDEX_TIME_RANGE {
            return search(GLOBAL_INDEX_DATE);
        }
        let (min_date, max_date) = tr.date_range();
        if min_date == max_date {
            return search(min_date);
        }
        let sets = search_per_day(ctx, (min_date, max_date), search)?;
        Ok(merge_sets(sets, max_suffixes.saturating_add(1)))
    }

    /// Returns all the metric names matching the Graphite query, which consists of `q_head` without wildcards
    /// and of `q_tail`.
    #[expect(clippy::too_many_arguments, reason = "the same arguments as in Go")]
    pub fn search_graphite_paths(
        &self,
        ctx: CancelCheck<'_>,
        qt: &Tracer,
        tenant: Tenant,
        tr: TimeRange,
        q_head: &[u8],
        q_tail: &[u8],
        max_paths: usize,
    ) -> Result<StringSet> {
        let qt = new_graphite_paths_span(qt, tr, q_head, q_tail, max_paths);
        let Some(tr) = self.adjust_time_range(&qt, tenant, tr) else { return Ok(StringSet::new()) };
        let mut search = GraphitePathsSearch { db: self, ctx, tenant, tr, max_paths, regexps: HashMap::new() };
        let paths = search.run(&qt, q_head, q_tail, 0).map_err(|e| self.wrap_error("search graphite paths", e))?;
        qt.printf(format_args!("found {} graphite paths", paths.len()));
        Ok(paths)
    }
}

fn new_graphite_paths_span(qt: &Tracer, tr: TimeRange, q_head: &[u8], q_tail: &[u8], max_paths: usize) -> Span {
    Span::new(
        qt,
        format_args!(
            "search graphite paths: timeRange={tr}, qHead={}, qTail={}, maxPaths={max_paths}",
            quote_bytes(q_head),
            quote_bytes(q_tail)
        ),
    )
}

struct GraphitePathsSearch<'a> {
    db: &'a IndexDb,
    ctx: CancelCheck<'a>,
    tenant: Tenant,
    tr: TimeRange,
    max_paths: usize,
    /// Compiled regexps for nodes of the query. The same node is matched for every parent path.
    regexps: HashMap<Vec<u8>, Rc<CompiledRegex>>,
}

impl GraphitePathsSearch<'_> {
    fn run(&mut self, qt: &Tracer, q_head: &[u8], q_tail: &[u8], depth: usize) -> Result<StringSet> {
        let max_paths = self.max_paths;
        // Also create a child tracer here to be able to track recursive calls.
        let qt = new_graphite_paths_span(qt, self.tr, q_head, q_tail, max_paths);
        ensure!(depth <= MAX_NESTING, "too many nodes with wildcards in the query; the maximum is {MAX_NESTING}");

        let Some(n) = q_tail.iter().position(|ch| b"*[{".contains(ch)) else {
            // Verify that the query matches a metric name.
            let path = [q_head, q_tail].concat();
            let suffixes = self.db.tag_value_suffixes(self.ctx, self.tenant, self.tr, &[], &path, b'.', 1)?;
            // There is a non-empty suffix if the query matches a metric name with additional suffix.
            let is_found = suffixes.iter().next().is_some_and(Vec::is_empty);
            return Ok(if is_found { StringSet::from([path]) } else { StringSet::new() });
        };
        let q_head = [q_head, &q_tail[..n]].concat();
        let suffixes = self.db.tag_value_suffixes(self.ctx, self.tenant, self.tr, &[], &q_head, b'.', max_paths)?;
        if suffixes.is_empty() {
            return Ok(StringSet::new());
        }
        ensure!(suffixes.len() < max_paths, "more than maxPaths={max_paths} suffixes found");

        let q_node = &q_tail[n..];
        // The rest of the query is missing if the node must match leafs.
        let (q_node, q_tail) = match q_node.iter().position(|&ch| ch == b'.') {
            Some(m) => (&q_node[..=m], Some(&q_node[m + 1..])),
            None => (q_node, None),
        };
        let re = self.get_regexp(q_node)?;
        let mut paths = StringSet::new();
        for suffix in suffixes {
            ensure!(paths.len() <= max_paths, "more than maxPaths={max_paths} paths found");
            if !re.is_match(&suffix) {
                continue;
            }
            let path = [&q_head[..], &suffix].concat();
            match q_tail {
                Some(q_tail) => paths.extend(self.run(&qt, &path, q_tail, depth + 1)?),
                None => _ = paths.insert(path),
            }
        }
        qt.printf(format_args!("found {} graphite paths", paths.len()));
        Ok(paths)
    }

    fn get_regexp(&mut self, q_node: &[u8]) -> Result<Rc<CompiledRegex>> {
        if let Some(re) = self.regexps.get(q_node) {
            return Ok(Rc::clone(re));
        }
        let re = Rc::new(regexutil::compile(&get_regexp_for_graphite_query(q_node)?)?);
        self.regexps.insert(q_node.to_vec(), Rc::clone(&re));
        Ok(re)
    }
}

/// Converts the Graphite query to a regexp.
fn get_regexp_for_graphite_query(q: &[u8]) -> Result<String> {
    let mut re = b"^".to_vec();
    let tail = append_regexp_for_graphite_query(&mut re, q, 0)?;
    ensure!(tail.is_empty(), "unexpected tail left after parsing {}: {}", quote_bytes(q), quote_bytes(tail));
    re.push(b'$');
    String::from_utf8(re).with_context(|| format!("invalid UTF-8 in the query {}", quote_bytes(q)))
}

/// Appends the regexp for `q` to `dst` until the end of the enclosing `{...}` or until a comma in it.
///
/// Returns the unparsed tail.
fn append_regexp_for_graphite_query<'a>(dst: &mut Vec<u8>, mut q: &'a [u8], depth: usize) -> Result<&'a [u8]> {
    ensure!(depth <= MAX_NESTING, "too many nested braces in the query; the maximum is {MAX_NESTING}");
    loop {
        let n = q.iter().position(|ch| b"*{}[,".contains(ch)).unwrap_or(q.len());
        dst.extend(quote_meta(&q[..n]));
        q = &q[n..];
        match q.first() {
            None | Some(b',' | b'}') => return Ok(q),
            Some(b'*') => {
                dst.extend_from_slice(b"[^.]*");
                q = &q[1..];
            }
            Some(b'{') => {
                let mut values = Vec::new();
                loop {
                    // Skip either the opening brace or the comma.
                    let mut value = Vec::new();
                    q = append_regexp_for_graphite_query(&mut value, &q[1..], depth + 1)?;
                    values.push(value);
                    match q.first() {
                        None => {
                            // The closing brace is missing.
                            dst.extend_from_slice(br"\{");
                            dst.extend(values.join(&b','));
                            return Ok(q);
                        }
                        Some(b',') => {}
                        Some(b'}') => break,
                        Some(_) => panicf!("BUG: unexpected first char at tail {}; want `.` or `}}`", quote_bytes(q)),
                    }
                }
                q = &q[1..];
                if let [value] = &values[..] {
                    dst.extend_from_slice(value);
                } else {
                    dst.extend_from_slice(b"(?:");
                    dst.extend(values.join(&b'|'));
                    dst.push(b')');
                }
            }
            Some(_) => {
                let Some(n) = q.iter().position(|&ch| ch == b']') else {
                    dst.extend(quote_meta(q));
                    return Ok(&[]);
                };
                dst.extend_from_slice(&q[..=n]);
                q = &q[n + 1..];
            }
        }
    }
}

impl IndexSearch<'_> {
    fn scan_tag_value_suffixes(
        &mut self,
        ctx: CancelCheck<'_>,
        date: u64,
        tag_key: &[u8],
        tag_value_prefix: &[u8],
        delimiter: u8,
        max_suffixes: usize,
    ) -> Result<StringSet> {
        let dmis = self.db.deleted_metric_ids();
        let Buffers { ts, kb, value: tag_value, .. } = &mut *self.b;
        let mut prefix = Vec::new();
        marshal_common_prefix_for_date(&mut prefix, self.tenant, date);
        marshal_tag_value(&mut prefix, tag_key);
        marshal_tag_value_no_trailing_tag_separator(&mut prefix, tag_value_prefix);
        let mut suffixes = StringSet::new();
        let mut pace_limiter = PaceLimiter::fast(ctx);
        ts.seek(&prefix);
        while suffixes.len() < max_suffixes
            && ts.next_item().with_context(|| {
                format!("error when searching for tag value suffixes for prefix {}", quote_bytes(&prefix))
            })?
        {
            pace_limiter.check()?;
            let item = ts.item();
            if !item.starts_with(&prefix) {
                break;
            }
            let row = TagRow::new(item, tag_ns_prefix(date))?;
            if row.metric_ids.count_matching(None, &dmis) == 0 {
                continue;
            }
            tag_value.clear();
            unescape_tag_value(tag_value, row.tag.value())?;
            let Some(suffix) = tag_value.get_mut(tag_value_prefix.len()..) else {
                bail!("too short tag value in the row {}", quote_bytes(item));
            };
            let Some(n) = suffix.iter().position(|&ch| ch == delimiter) else {
                // Found leaf tag value that doesn't have delimiters after the given tag_value_prefix.
                insert(&mut suffixes, suffix);
                continue;
            };
            // Found non-leaf tag value. Extract suffix that end with the given delimiter.
            let suffix = &mut suffix[..=n];
            insert(&mut suffixes, suffix);
            if delimiter == u8::MAX {
                continue;
            }
            // Search for the next suffix
            suffix[n] += 1;
            set_key(kb, &[&prefix]);
            marshal_tag_value_no_trailing_tag_separator(kb, suffix);
            ts.seek(kb);
        }
        Ok(suffixes)
    }
}

fn insert(set: &mut StringSet, s: &[u8]) {
    if !set.contains(s) {
        set.insert(s.to_vec());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_regexp_for_graphite_node_query() {
        let f = |q: &str, expected: &str| {
            let re = get_regexp_for_graphite_query(q.as_bytes()).unwrap();
            assert_eq!(re, expected, "{q:?}");
            regexutil::compile(&re).unwrap();
        };
        f(r"", r"^$");
        f(r"*", r"^[^.]*$");
        f(r"foo.", r"^foo\.$");
        f(r"foo.bar", r"^foo\.bar$");
        f(r"{foo,b*ar,b[a-z]}", r"^(?:foo|b[^.]*ar|b[a-z])$");
        f(r"[-a-zx.]", r"^[-a-zx.]$");
        f(r"**", r"^[^.]*[^.]*$");
        f(r"a*[de]{x,y}z", r"^a[^.]*[de](?:x|y)z$");
        f(r"foo{bar", r"^foo\{bar$");
        f(r"foo{ba,r", r"^foo\{ba,r$");
        f(r"foo[bar", r"^foo\[bar$");
        f(r"foo{bar}", r"^foobar$");
        f(r"foo{bar,,b{{a,b*},z},[x-y]*z}a", r"^foo(?:bar||b(?:(?:a|b[^.]*)|z)|[x-y][^.]*z)a$");
    }

    #[test]
    fn deeply_nested_query_is_rejected() {
        let err = get_regexp_for_graphite_query(&b"{".repeat(1_000_000)).unwrap_err();
        assert!(err.to_string().contains("too many nested braces"), "{err}");
    }
}
