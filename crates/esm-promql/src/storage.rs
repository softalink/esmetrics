//! Stand-ins for the `lib/storage` types used by queries: `MetricName`, `Tag` and `TagFilter`.
//!
//! `esm-storage` is being ported separately. Once it exports these types, this module
//! must become a re-export of them.
use std::fmt;

use esm_runtime::gofmt;
use esm_util::stringsutil::limit_string_len;

use crate::product::Tenant;

/// A single label of a [`MetricName`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tag {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

impl Clone for Tag {
    fn clone(&self) -> Self {
        Self { key: self.key.clone(), value: self.value.clone() }
    }

    /// Reuses the buffers, which matters for rollups copying the names of many series.
    fn clone_from(&mut self, src: &Self) {
        self.key.clone_from(&src.key);
        self.value.clone_from(&src.value);
    }
}

/// A metric name with labels.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MetricName {
    pub tenant: Tenant,
    pub metric_group: Vec<u8>,
    /// Sorted by key for the canonical view.
    pub tags: Vec<Tag>,
}

const METRIC_GROUP_TAG_KEY: &[u8] = b"__name__";

fn has_tag(tags: &[String], key: &[u8]) -> bool {
    tags.iter().any(|t| t.as_bytes() == key)
}

impl MetricName {
    pub fn reset(&mut self) {
        self.tenant = Tenant::default();
        self.metric_group.clear();
        self.tags.clear();
    }

    /// Copies `src` into `self`, reusing the buffers.
    pub fn copy_from(&mut self, src: &MetricName) {
        self.tenant = src.tenant;
        self.metric_group.clone_from(&src.metric_group);
        self.tags.clone_from(&src.tags);
    }

    pub fn add_tag(&mut self, key: impl AsRef<[u8]>, value: impl AsRef<[u8]>) {
        let (key, value) = (key.as_ref(), value.as_ref());
        if key == METRIC_GROUP_TAG_KEY {
            self.metric_group.extend_from_slice(value);
            return;
        }
        self.tags.push(Tag { key: key.to_vec(), value: value.to_vec() });
    }

    pub fn reset_metric_group(&mut self) {
        self.metric_group.clear();
    }

    /// Removes all the tags not included in `on_tags`.
    pub fn remove_tags_on(&mut self, on_tags: &[String]) {
        if !has_tag(on_tags, METRIC_GROUP_TAG_KEY) {
            self.reset_metric_group();
        }
        self.tags.retain(|t| has_tag(on_tags, &t.key));
    }

    /// Removes the tag with the given key.
    pub fn remove_tag(&mut self, key: impl AsRef<[u8]>) {
        let key = key.as_ref();
        if key == METRIC_GROUP_TAG_KEY {
            self.reset_metric_group();
            return;
        }
        self.tags.retain(|t| t.key != key);
    }

    /// Removes all the tags included in `ignoring_tags`.
    pub fn remove_tags_ignoring(&mut self, ignoring_tags: &[String]) {
        if ignoring_tags.is_empty() {
            return;
        }
        if has_tag(ignoring_tags, METRIC_GROUP_TAG_KEY) {
            self.reset_metric_group();
        }
        self.tags.retain(|t| !has_tag(ignoring_tags, &t.key));
    }

    /// Returns the value of the tag, or an empty slice if there is no such tag.
    pub fn get_tag_value(&self, key: impl AsRef<[u8]>) -> &[u8] {
        let key = key.as_ref();
        if key == METRIC_GROUP_TAG_KEY {
            return &self.metric_group;
        }
        self.tags.iter().find(|t| t.key == key).map_or(&[], |t| &t.value)
    }

    /// Copies the tags of `src` listed in `add_tags` (or all of them for `*`), adding `prefix`
    /// to the copied label names. Tags listed in `skip_tags` are skipped.
    pub fn set_tags(&mut self, add_tags: &[String], prefix: &[u8], skip_tags: &[String], src: &MetricName) {
        let mut key = Vec::new();
        if add_tags.len() == 1 && add_tags[0] == "*" {
            for tag in &src.tags {
                if has_tag(skip_tags, &tag.key) {
                    continue;
                }
                key.clear();
                key.extend_from_slice(prefix);
                key.extend_from_slice(&tag.key);
                self.set_tag_bytes(&key, &tag.value);
            }
            return;
        }
        for tag_name in add_tags {
            if skip_tags.contains(tag_name) {
                continue;
            }
            if tag_name.as_bytes() == METRIC_GROUP_TAG_KEY {
                self.metric_group.clone_from(&src.metric_group);
                continue;
            }
            let Some(src_tag) = src.tags.iter().find(|t| t.key == tag_name.as_bytes()) else {
                self.remove_tag(tag_name);
                continue;
            };
            key.clear();
            key.extend_from_slice(prefix);
            key.extend_from_slice(tag_name.as_bytes());
            self.set_tag_bytes(&key, &src_tag.value);
        }
    }

    pub fn set_tag_bytes(&mut self, key: &[u8], value: &[u8]) {
        if let Some(t) = self.tags.iter_mut().find(|t| t.key == key) {
            t.value.clear();
            t.value.extend_from_slice(value);
            return;
        }
        self.add_tag(key, value);
    }
}

impl fmt::Display for MetricName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut tags: Vec<&Tag> = self.tags.iter().collect();
        tags.sort_by(|a, b| a.key.cmp(&b.key));
        write!(f, "{}{}{{", self.tenant, String::from_utf8_lossy(&self.metric_group))?;
        for (i, t) in tags.iter().enumerate() {
            let sep = if i > 0 { "," } else { "" };
            let key = String::from_utf8_lossy(&t.key);
            write!(f, "{sep}{key}={}", gofmt::quote(&String::from_utf8_lossy(&t.value)))?;
        }
        f.write_str("}")
    }
}

/// A single label filter of a series selector.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagFilter {
    /// Empty for `__name__`.
    pub key: Vec<u8>,
    pub value: Vec<u8>,
    pub is_negative: bool,
    pub is_regexp: bool,
}

impl TagFilter {
    /// Appends the encoded filter to `dst`, as `TagFilter.Marshal` does.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        esm_encoding::encoding::marshal_bytes(dst, &self.key);
        esm_encoding::encoding::marshal_bytes(dst, &self.value);
        dst.push(u8::from(self.is_negative) << 1 | u8::from(self.is_regexp));
    }
}

impl fmt::Display for TagFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let op = match (self.is_negative, self.is_regexp) {
            (true, true) => "!~",
            (true, false) => "!=",
            (false, true) => "=~",
            (false, false) => "=",
        };
        let value = gofmt::quote(&limit_string_len(&String::from_utf8_lossy(&self.value), 60));
        if self.key.is_empty() {
            return write!(f, "__name__{op}{value}");
        }
        write!(f, "{}{op}{value}", String::from_utf8_lossy(&self.key))
    }
}

/// `storage.TimestampToHumanReadableFormat`
pub fn timestamp_to_human_readable_format(timestamp_ms: i64) -> String {
    crate::gocompat::time::format_rfc3339_millis(timestamp_ms)
}
