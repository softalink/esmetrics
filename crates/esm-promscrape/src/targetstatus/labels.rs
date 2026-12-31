//! The original labels of a target, kept compressed, as there may be many large sets.
use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};

use esm_encoding::zstd;
use esm_protocol::promrelabel::sort_labels;
use esm_protocol::promutil::Labels;
use esm_runtime::fatalf;
use esm_util::stringsutil::append_json_string;
use xxhash_rust::xxh64::Xxh64;

use crate::redact::redact_label_value;
use crate::scrapework::labels_string;

pub(crate) struct CompressedLabels {
    pub hash_key: u64,
    /// Identifies the target in the URLs of the status pages.
    pub target_id: String,
    pub address: String,
    pub job: String,
    /// The labels as JSON, without credentials.
    data: Vec<u8>,
}

impl CompressedLabels {
    /// Sorts `src` and keeps a copy of it.
    pub(crate) fn new(src: &mut Labels) -> CompressedLabels {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        sort_labels(&mut src.labels);
        let mut hash = Xxh64::new(0);
        let mut json = String::from("{");
        let (mut address, mut job) = (String::new(), String::new());
        for (i, label) in src.labels.iter().enumerate() {
            let name = String::from_utf8_lossy(&label.name);
            let value = String::from_utf8_lossy(&label.value);
            let shown = redact_label_value(&name, &value);
            if name == "__address__" {
                address = shown.clone().into_owned();
            } else if name == "job" {
                job = shown.clone().into_owned();
            }
            if i > 0 {
                json.push(',');
            }
            append_json_string(&mut json, &name, true);
            json.push(':');
            append_json_string(&mut json, &shown, true);
            // Annotations change, so they don't identify the object.
            if !(name.starts_with("__meta_kubernetes_") && name.contains("_annotation_")) {
                hash.update(&label.name);
                hash.update(&label.value);
            }
        }
        json.push('}');
        let mut data = Vec::new();
        zstd::compress_level(&mut data, json.as_bytes(), 1);
        data.shrink_to_fit();
        CompressedLabels {
            hash_key: hash.digest(),
            target_id: format!("{:016x}", NEXT_ID.fetch_add(1, Ordering::Relaxed)),
            address,
            job,
            data,
        }
    }

    /// The labels as a JSON object.
    pub(crate) fn json(&self) -> String {
        let mut dst = Vec::new();
        match zstd::decompress(&mut dst, &self.data) {
            Ok(()) => String::from_utf8_lossy(&dst).into_owned(),
            Err(e) => fatalf!("BUG: cannot Decompress labels: {:#}", e),
        }
    }

    pub(crate) fn labels(&self) -> Labels<'static> {
        // JSON escapes are the only difference from the input, which was a label set.
        let map: Result<BTreeMap<String, String>, _> = serde_json::from_str(&self.json()).map_err(io::Error::from);
        match map {
            Ok(map) => Labels::from_map(map),
            Err(e) => fatalf!("BUG: cannot parse decompressed labels: {}", e),
        }
    }

    pub(crate) fn labels_string(&self) -> String {
        labels_string(&self.labels())
    }
}
