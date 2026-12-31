//! Caches for regexps used in tag filters.
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result};
use esm_cache::lrucache::{Cache, Entry};
use esm_runtime::memory;
use esm_util::regexutil;

use super::matcher::{Matcher, get_optimized_matcher};
use crate::storage::index_key::{ESCAPE_CHAR, KV_SEPARATOR_CHAR};

fn new_cache<E: Entry>() -> Cache<E> {
    let max_size = (0.05 * memory::allowed() as f64) as u64;
    Cache::new(move || max_size)
}

static REGEXP_CACHE: LazyLock<Cache<RegexpCacheValue>> = LazyLock::new(new_cache);
static PREFIXES_CACHE: LazyLock<Cache<PrefixSuffix>> = LazyLock::new(new_cache);

pub(super) struct RegexpCacheValue {
    pub(super) or_values: Vec<String>,
    pub(super) re_match: Arc<Matcher>,
    pub(super) re_cost: u64,
    pub(super) literal_suffix: Vec<u8>,
    size_bytes: u64,
}

impl Entry for RegexpCacheValue {
    fn size_bytes(&self) -> u64 {
        self.size_bytes
    }
}

struct PrefixSuffix {
    prefix: String,
    suffix: String,
}

impl Entry for PrefixSuffix {
    fn size_bytes(&self) -> u64 {
        (self.prefix.len() + self.suffix.len() + size_of::<Self>()) as u64
    }
}

macro_rules! cache_stats {
    ($($(#[$meta:meta])* $name:ident($cache:ident.$method:ident) -> $ty:ty;)*) => { $(
        $(#[$meta])*
        pub fn $name() -> $ty {
            $cache.$method()
        }
    )* };
}
cache_stats! {
    /// Returns the number of cached regexps for tag filters.
    regexp_cache_size(REGEXP_CACHE.len) -> usize;
    /// Returns an approximate size in bytes for the cached regexps for tag filters.
    regexp_cache_size_bytes(REGEXP_CACHE.size_bytes) -> u64;
    /// Returns the maximum size in bytes for the cached regexps for tag filters.
    regexp_cache_max_size_bytes(REGEXP_CACHE.size_max_bytes) -> u64;
    /// Returns the number of requests to regexp cache for tag filters.
    regexp_cache_requests(REGEXP_CACHE.requests) -> u64;
    /// Returns the number of cache misses for regexp cache for tag filters.
    regexp_cache_misses(REGEXP_CACHE.misses) -> u64;
    /// Returns the number of cached regexp prefixes for tag filters.
    regexp_prefixes_cache_size(PREFIXES_CACHE.len) -> usize;
    /// Returns an approximate size in bytes for cached regexp prefixes for tag filters.
    regexp_prefixes_cache_size_bytes(PREFIXES_CACHE.size_bytes) -> u64;
    /// Returns the maximum size in bytes for cached regexp prefixes for tag filters in bytes.
    regexp_prefixes_cache_max_size_bytes(PREFIXES_CACHE.size_max_bytes) -> u64;
    /// Returns the number of requests to regexp prefixes cache.
    regexp_prefixes_cache_requests(PREFIXES_CACHE.requests) -> u64;
    /// Returns the number of cache misses for regexp prefixes cache.
    regexp_prefixes_cache_misses(PREFIXES_CACHE.misses) -> u64;
}

/// Replaces special chars with their escaped form used in the index, i.e. `\x01` with `\x001`.
///
/// The chars may be written in `expr` either as is or as `\x01`.
fn escape_tag_chars(expr: &str) -> String {
    let mut escaped = String::with_capacity(expr.len());
    let mut tail = expr;
    while let Some(ch) = tail.chars().next() {
        let written = tail.strip_prefix(r"\x0").and_then(|s| s.chars().next()).filter(|ch| ('0'..='2').contains(ch));
        if let Some(digit) = written {
            escaped.push_str(r"\x00");
            escaped.push(digit);
            tail = &tail[r"\x00".len()..];
            continue;
        }
        if ch <= char::from(KV_SEPARATOR_CHAR) {
            escaped.push_str(r"\x00");
            escaped.push(char::from(b'0' + ch as u8));
        } else {
            escaped.push(ch);
        }
        tail = &tail[ch.len_utf8()..];
    }
    escaped
}

/// Reverses [`escape_tag_chars`] for a literal from the regexp.
fn unescape_tag_chars(literal: &[u8]) -> Vec<u8> {
    let mut unescaped = Vec::with_capacity(literal.len());
    let mut tail = literal;
    while let Some((&ch, next)) = tail.split_first() {
        let escaped = tail.strip_prefix(br"\x00").or_else(|| tail.strip_prefix(&[ESCAPE_CHAR]));
        if let Some([digit @ b'0'..=b'2', rest @ ..]) = escaped {
            unescaped.push(digit - b'0');
            tail = rest;
        } else {
            unescaped.push(ch);
            tail = next;
        }
    }
    unescaped
}

pub(super) fn get_regexp_from_cache(expr: &str) -> Result<Arc<RegexpCacheValue>> {
    if let Some(rcv) = REGEXP_CACHE.get_entry(expr) {
        // Fast path - the regexp found in the cache.
        return Ok(rcv);
    }
    // Slow path - build the regexp.
    let escaped = escape_tag_chars(expr);
    let anchored = format!("^({escaped})$");
    let re = regexutil::compile(&anchored).with_context(|| format!("invalid regexp {anchored:?}"))?;

    let or_values = regexutil::get_or_values_prom_regex(&escaped);
    let (re_match, literal_suffix, re_cost) = if or_values.is_empty() {
        get_optimized_matcher(move |b| re.is_match(b), &escaped)
    } else {
        let values = or_values.iter().map(|v| v.as_bytes().to_vec()).collect();
        let (matcher, cost) = Matcher::from_or_values(values);
        (matcher, Vec::new(), cost)
    };
    let literal_suffix = unescape_tag_chars(&literal_suffix);
    // heuristic for in-memory size
    let size_bytes = (8 * expr.len() + literal_suffix.len()) as u64;
    let rcv =
        Arc::new(RegexpCacheValue { or_values, re_match: Arc::new(re_match), re_cost, literal_suffix, size_bytes });
    REGEXP_CACHE.put_entry(expr, Arc::clone(&rcv));
    Ok(rcv)
}

/// Splits `expr` into a plain prefix and a regexp suffix.
pub(super) fn simplify_regexp(expr: &str) -> (String, String) {
    if let Some(ps) = PREFIXES_CACHE.get_entry(expr) {
        // Fast path - the simplified expr is found in the cache.
        return (ps.prefix.clone(), ps.suffix.clone());
    }
    // Slow path - simplify the expr.
    let (prefix, suffix) = regexutil::simplify_prom_regex(expr);
    PREFIXES_CACHE.put_entry(expr, Arc::new(PrefixSuffix { prefix: prefix.clone(), suffix: suffix.clone() }));
    (prefix, suffix)
}

#[cfg(test)]
mod tests {
    use super::{escape_tag_chars, unescape_tag_chars};

    #[test]
    fn escaping_of_tag_chars() {
        for (expr, escaped) in [
            ("foo.*", "foo.*"),
            ("a\x00b\x01c\x02d\x03", "a\\x000b\\x001c\\x002d\x03"),
            (r"\x00\x01\x02\x03\x0", r"\x000\x001\x002\x03\x0"),
            ("тест\x01", "тест\\x001"),
        ] {
            assert_eq!(escape_tag_chars(expr), escaped);
        }
        assert_eq!(unescape_tag_chars(b"a\x000\x001\x002\x003b"), b"a\x00\x01\x02\x003b");
        assert_eq!(unescape_tag_chars(br"a\x000\x001\x003"), b"a\x00\x01\\x003");
    }
}
