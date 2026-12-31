//! Metric names with tags and their encodings.
use anyhow::{Context, Result, ensure};
use esm_encoding::encoding;
use esm_runtime::panicf;

use super::index_key::{marshal_tag_value, unmarshal_tag_value};
use super::quote::quote_bytes;
use crate::tenant::Tenant;

pub(super) mod marshaled;
mod sort;

pub use marshaled::{MarshaledMetricName, MarshaledTag};

/// The name of the tag holding the metric group.
pub const METRIC_GROUP_TAG_KEY: &[u8] = b"__name__";

/// A (key, value) tag for metric.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Tag {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

impl Tag {
    /// Appends marshaled tag to `dst`.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        marshal_tag_value(dst, &self.key);
        marshal_tag_value(dst, &self.value);
    }

    /// Replaces `self` with the tag unmarshaled from `src` and returns the rest of `src`.
    pub fn unmarshal<'a>(&mut self, src: &'a [u8]) -> Result<&'a [u8]> {
        self.key.clear();
        self.value.clear();
        let src = unmarshal_tag_value(&mut self.key, src).context("cannot unmarshal key")?;
        unmarshal_tag_value(&mut self.value, src).context("cannot unmarshal value")
    }
}

/// A metric name.
///
/// Names of tags in method arguments are byte strings, since they may be invalid UTF-8.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct MetricName {
    pub tenant: Tenant,
    pub metric_group: Vec<u8>,
    /// Tags are optional. They must be sorted by key for canonical view, see [`Self::sort_tags`].
    pub tags: Vec<Tag>,
}

fn has_tag<S: AsRef<[u8]>>(tags: &[S], key: &[u8]) -> bool {
    tags.iter().any(|t| t.as_ref() == key)
}

impl MetricName {
    pub fn reset(&mut self) {
        self.tenant = Tenant::default();
        self.metric_group.clear();
        self.tags.clear();
    }

    /// Adds new tag with the given `key` and `value`. The value of `__name__` is appended to the metric group.
    pub fn add_tag(&mut self, key: impl AsRef<[u8]>, value: impl AsRef<[u8]>) {
        let (key, value) = (key.as_ref(), value.as_ref());
        if key == METRIC_GROUP_TAG_KEY {
            self.metric_group.extend_from_slice(value);
        } else {
            self.tags.push(Tag { key: key.to_vec(), value: value.to_vec() });
        }
    }

    pub fn reset_metric_group(&mut self) {
        self.metric_group.clear();
    }

    /// Removes all the tags not included to `on_tags`.
    pub fn remove_tags_on<S: AsRef<[u8]>>(&mut self, on_tags: &[S]) {
        if !has_tag(on_tags, METRIC_GROUP_TAG_KEY) {
            self.reset_metric_group();
        }
        self.tags.retain(|tag| has_tag(on_tags, &tag.key));
    }

    /// Removes the tag with the given key.
    pub fn remove_tag(&mut self, tag_key: impl AsRef<[u8]>) {
        let tag_key = tag_key.as_ref();
        if tag_key == METRIC_GROUP_TAG_KEY {
            self.reset_metric_group();
        } else {
            self.tags.retain(|tag| tag.key != tag_key);
        }
    }

    /// Removes all the tags included in `ignoring_tags`.
    pub fn remove_tags_ignoring<S: AsRef<[u8]>>(&mut self, ignoring_tags: &[S]) {
        if has_tag(ignoring_tags, METRIC_GROUP_TAG_KEY) {
            self.reset_metric_group();
        }
        self.tags.retain(|tag| !has_tag(ignoring_tags, &tag.key));
    }

    /// Returns the value of the given tag.
    pub fn get_tag_value(&self, tag_key: impl AsRef<[u8]>) -> Option<&[u8]> {
        let tag_key = tag_key.as_ref();
        if tag_key == METRIC_GROUP_TAG_KEY {
            return Some(&self.metric_group);
        }
        self.tags.iter().find(|tag| tag.key == tag_key).map(|tag| &tag.value[..])
    }

    /// Sets tags from `src` with keys matching `add_tags`, or all the tags if it is `["*"]`.
    ///
    /// It adds `prefix` to copied label names. Tags from `skip_tags` are skipped.
    pub fn set_tags<A: AsRef<[u8]>, S: AsRef<[u8]>>(
        &mut self,
        add_tags: &[A],
        prefix: &[u8],
        skip_tags: &[S],
        src: &MetricName,
    ) {
        if let [tag] = add_tags
            && tag.as_ref() == b"*"
        {
            for tag in src.tags.iter().filter(|tag| !has_tag(skip_tags, &tag.key)) {
                self.set_tag(&[prefix, &tag.key].concat(), &tag.value);
            }
            return;
        }
        for tag_name in add_tags.iter().map(AsRef::as_ref).filter(|name| !has_tag(skip_tags, name)) {
            if tag_name == METRIC_GROUP_TAG_KEY {
                self.metric_group.clone_from(&src.metric_group);
                continue;
            }
            match src.tags.iter().find(|tag| tag.key == tag_name) {
                Some(tag) => self.set_tag(&[prefix, tag_name].concat(), &tag.value),
                None => self.remove_tag(tag_name),
            }
        }
    }

    /// Sets the tag with the given `key` to the given `value`.
    pub fn set_tag(&mut self, key: &[u8], value: &[u8]) {
        match self.tags.iter_mut().find(|tag| tag.key == key) {
            Some(tag) => {
                tag.value.clear();
                tag.value.extend_from_slice(value);
            }
            None => self.add_tag(key, value),
        }
    }

    /// Appends marshaled `self` to `dst`.
    ///
    /// [`Self::sort_tags`] must be called before calling this function in order to sort and de-duplicate tags.
    pub fn marshal(&self, dst: &mut Vec<u8>) {
        dst.extend_from_slice(&self.tenant.to_be_bytes());
        self.marshal_without_tenant(dst);
    }

    /// Like [`Self::marshal`], but skips the tenant.
    pub fn marshal_without_tenant(&self, dst: &mut Vec<u8>) {
        let tags_size: usize = self.tags.iter().map(|tag| tag.key.len() + tag.value.len() + 2).sum();
        dst.reserve(self.metric_group.len() + 1 + tags_size);
        marshal_tag_value(dst, &self.metric_group);
        for tag in &self.tags {
            tag.marshal(dst);
        }
    }

    /// Replaces `self` with the name unmarshaled from `src`. The memory of the previous name is reused.
    pub fn unmarshal(&mut self, src: &[u8]) -> Result<()> {
        let (tenant, src) = Tenant::split_name(src)?;
        self.unmarshal_without_tenant(src)?;
        self.tenant = tenant;
        Ok(())
    }

    /// Replaces `self` with the name marshaled by [`Self::marshal_without_tenant`]. The tenant is reset.
    pub fn unmarshal_without_tenant(&mut self, src: &[u8]) -> Result<()> {
        self.tenant = Tenant::default();
        self.metric_group.clear();
        let mut src = unmarshal_tag_value(&mut self.metric_group, src).context("cannot unmarshal MetricGroup")?;
        // There is no need in verifying for identical tag keys, since they must be handled by sort_tags
        // before calling marshal.
        let mut n = 0;
        while !src.is_empty() {
            if n == self.tags.len() {
                self.tags.push(Tag::default());
            }
            src = self.tags[n].unmarshal(src).context("cannot unmarshal tag")?;
            n += 1;
        }
        self.tags.drain(n..);
        Ok(())
    }

    /// Replaces `self` with the name marshaled by [`marshal_metric_name_raw`].
    pub fn unmarshal_raw(&mut self, src: &[u8]) -> Result<()> {
        self.reset();
        let (tenant, mut src) = Tenant::split_raw_name(src)?;
        self.tenant = tenant;
        while !src.is_empty() {
            let (key, tail) = unmarshal_bytes_fast(src).context("cannot decode key")?;
            let (value, tail) = unmarshal_bytes_fast(tail).context("cannot decode value")?;
            src = tail;
            if key.is_empty() {
                self.metric_group.clear();
                self.metric_group.extend_from_slice(value);
            } else {
                self.add_tag(key, value);
            }
        }
        Ok(())
    }
}

/// User-readable representation of the metric name with sorted tags.
impl std::fmt::Display for MetricName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut mn = self.clone();
        mn.sort_tags();
        write!(f, "{}{}{{", mn.tenant, String::from_utf8_lossy(&mn.metric_group))?;
        for (i, tag) in mn.tags.iter().enumerate() {
            let separator = if i > 0 { "," } else { "" };
            write!(f, "{separator}{}={}", String::from_utf8_lossy(&tag.key), quote_bytes(&tag.value))?;
        }
        f.write_str("}")
    }
}

/// Appends marshaled (name, value) `labels` to `dst`. The name starts with `tenant`.
///
/// Labels with empty values are skipped, since they have no sense in Prometheus.
///
/// The result must be unmarshaled with [`MetricName::unmarshal_raw`].
pub fn marshal_metric_name_raw<'a>(
    dst: &mut Vec<u8>,
    tenant: Tenant,
    labels: impl IntoIterator<Item = (&'a [u8], &'a [u8])>,
) {
    dst.extend_from_slice(&tenant.to_be_bytes());
    marshal_labels_raw(dst, labels);
}

fn marshal_labels_raw<'a>(dst: &mut Vec<u8>, labels: impl IntoIterator<Item = (&'a [u8], &'a [u8])>) {
    for (name, value) in labels {
        if value.is_empty() {
            continue;
        }
        marshal_bytes_fast(dst, if name == METRIC_GROUP_TAG_KEY { &[] } else { name });
        marshal_bytes_fast(dst, value);
    }
}

/// Appends a label to the raw name. Labels with empty values are skipped.
pub fn marshal_metric_label_raw(dst: &mut Vec<u8>, name: &[u8], value: &[u8]) {
    marshal_labels_raw(dst, [(name, value)]);
}

/// Appends the metric group to the raw name with other labels.
///
/// This gives the same result as [`marshal_metric_name_raw`] with the group as the last label.
pub fn marshal_metric_group_raw(dst: &mut Vec<u8>, metric_group: &[u8]) {
    marshal_metric_label_raw(dst, METRIC_GROUP_TAG_KEY, metric_group);
}

fn marshal_bytes_fast(dst: &mut Vec<u8>, s: &[u8]) {
    let Ok(len) = u16::try_from(s.len()) else {
        panicf!("BUG: s len {} cannot exceed {}", s.len(), u16::MAX);
    };
    encoding::marshal_uint16(dst, len);
    dst.extend_from_slice(s);
}

/// Returns the first string of a raw metric name after its tenant, and the rest of `src`. Names and values of labels alternate.
///
/// An empty name stands for the metric group.
pub fn unmarshal_bytes_fast(src: &[u8]) -> Result<(&[u8], &[u8])> {
    ensure!(src.len() >= 2, "cannot decode size form src={src:X?}; it must be at least 2 bytes");
    let n = usize::from(encoding::unmarshal_uint16(src));
    let src = &src[2..];
    ensure!(src.len() >= n, "too short src={src:X?}; it must be at least {n} bytes");
    Ok(src.split_at(n))
}

#[cfg(test)]
mod tests;
