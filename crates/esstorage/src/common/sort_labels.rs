//! `sort_labels.go`.
use esm_protocol::prompb::Label;
use esm_runtime::flag;

flag!(SORT_LABELS: bool, "sortLabels", false,
    "Whether to sort labels for samples ingested via esstorage ingestion APIs when -enableIngestionAPI is enabled. \
     This may be needed for reducing memory usage at storage when the order of labels in incoming samples is random. \
     For example, if m{k1=\"v1\",k2=\"v2\"} may be sent as m{k2=\"v2\",k1=\"v1\"}. \
     Enabled sorting for labels can slow down ingestion performance a bit");

/// Sorts `labels` by name if the `-sortLabels` flag is set.
pub(super) fn sort_labels_if_needed(labels: &mut [Label<'_>]) {
    if *SORT_LABELS.get() {
        labels.sort_by(|a, b| a.name.cmp(&b.name));
    }
}
