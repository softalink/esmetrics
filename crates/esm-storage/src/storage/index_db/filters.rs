//! Helpers for lists of tag filters and for tracing.
use std::borrow::Borrow;
use std::fmt::{Arguments, Display, Formatter};
use std::ops::Deref;
use std::sync::Arc;

use esm_runtime::querytracer::Tracer;

use crate::storage::tag_filters::{TagFilter, TagFilters, get_common_metric_name_for_tag_filterss};

fn write_list(f: &mut Formatter<'_>, items: impl Iterator<Item = impl Display>) -> std::fmt::Result {
    f.write_str("[")?;
    for (i, item) in items.enumerate() {
        let separator = if i > 0 { " " } else { "" };
        write!(f, "{separator}{item}")?;
    }
    f.write_str("]")
}

/// Displays the alternative sets of filters.
pub(in crate::storage) struct Filters<'a>(pub(in crate::storage) &'a [Arc<TagFilters>]);

impl Display for Filters<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write_list(f, self.0.iter())
    }
}

/// Displays the list of filters.
pub(super) struct FilterList<'a, T>(pub(super) &'a [T]);

impl<T: Borrow<TagFilter>> Display for FilterList<'_, T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write_list(f, self.0.iter().map(Borrow::borrow))
    }
}

/// Returns true if `tfss` contain only a single filter by exact metric name.
pub(super) fn is_single_metric_name_filter(tfss: &[Arc<TagFilters>]) -> bool {
    matches!(tfss, [tfs] if tfs.tfs.len() == 1) && get_common_metric_name_for_tag_filterss(tfss).is_some()
}

/// A tracer, which is finished on drop.
pub(in crate::storage) struct Span(Tracer);

impl Span {
    pub(in crate::storage) fn new(parent: &Tracer, message: Arguments<'_>) -> Self {
        Self(parent.new_child(message))
    }
}

impl Deref for Span {
    type Target = Tracer;

    fn deref(&self) -> &Tracer {
        &self.0
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        self.0.done();
    }
}
