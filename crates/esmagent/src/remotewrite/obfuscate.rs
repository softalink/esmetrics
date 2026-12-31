//! `obfuscate.go`: hashing of label values.
use std::collections::HashMap;

use esm_protocol::prompb::TimeSeries;
use sha2::{Digest, Sha256};

use super::flags::OBFUSCATE_LABELS;
use crate::series::{SeriesBuf, borrow_labels};

/// The hex digest of a label value.
type HexDigest = [u8; 64];

/// The digests of the label values to hide. Values are often repeated within a batch.
pub(super) struct Obfuscator<'a> {
    label_names: &'a [String],
    digests: HashMap<&'a [u8], HexDigest>,
}

fn sha256_hex(value: &[u8]) -> HexDigest {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(value);
    std::array::from_fn(|i| {
        let byte = digest[i / 2];
        DIGITS[usize::from(if i % 2 == 0 { byte >> 4 } else { byte & 0xf })]
    })
}

impl<'a> Obfuscator<'a> {
    pub fn new(tss: &[TimeSeries<'a, 'a>], label_names: &'a [String]) -> Self {
        let mut digests = HashMap::new();
        for ts in tss {
            for label in label_names.iter().filter_map(|name| ts.labels.iter().find(|l| *l.name == *name.as_bytes())) {
                digests.entry(&*label.value).or_insert_with(|| sha256_hex(&label.value));
            }
        }
        Self { label_names, digests }
    }

    /// Replaces the values of the labels in `tss`, which must be the series passed to [`Obfuscator::new`].
    pub fn apply<'b>(&'b self, tss: &[TimeSeries<'b, 'b>]) -> SeriesBuf<'b> {
        let mut dst = SeriesBuf::for_series(tss, 0);
        for ts in tss {
            dst.labels.extend(borrow_labels(ts.labels));
            let labels = dst.pending_labels();
            for name in self.label_names {
                if let Some(label) = labels.iter_mut().find(|l| *l.name == *name.as_bytes())
                    && let Some(digest) = self.digests.get(&*label.value)
                {
                    label.value = digest.as_slice().into();
                }
            }
            dst.finish_series(ts.samples);
        }
        dst
    }
}

/// The labels to obfuscate for the `-remoteWrite.url` at `idx`.
pub(super) fn obfuscate_labels(idx: usize) -> Vec<String> {
    parse_label_names(OBFUSCATE_LABELS.get().get_optional_arg(idx))
}

fn parse_label_names(s: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in s.split("^^").filter(|name| !name.is_empty()) {
        // Hashing a label twice would hide it from those who know the hash.
        if !names.iter().any(|n| n == name) {
            names.push(name.to_owned());
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use esm_protocol::prompb::{Label, Sample};
    use esm_runtime::flagutil::{ArrayString, FlagValue};

    use super::*;

    type Labels<'a> = &'a [(&'a str, &'a str)];

    #[test]
    fn remote_write_obfuscate_labels() {
        let samples = [Sample { value: 1.0, timestamp: 0 }];
        let labels = |labels: Labels<'_>| -> Vec<Label<'static>> {
            labels.iter().map(|&(name, value)| Label::owned(name, value)).collect()
        };
        let f = |obfuscate_label_list: &str, input: &[Labels<'_>], expected: &[Labels<'_>]| {
            // The flag value, as set by Go's test.
            let flag = ArrayString(vec![obfuscate_label_list.to_owned()]);
            let names = parse_label_names(flag.get_optional_arg(0));
            let input: Vec<_> = input.iter().map(|l| labels(l)).collect();
            let tss: Vec<_> = input.iter().map(|labels| TimeSeries { labels, samples: &samples }).collect();
            let obfuscator = Obfuscator::new(&tss, &names);
            let output = obfuscator.apply(&tss);
            let expected: Vec<_> = expected.iter().map(|l| labels(l)).collect();
            let expected: Vec<_> = expected.iter().map(|labels| TimeSeries { labels, samples: &samples }).collect();
            assert_eq!(output.timeseries(), expected, "{obfuscate_label_list:?}");
        };
        // The digests of "123" and "1234".
        let sha123 = "a665a45920422f9d417e4867efdc4fb8a04a1f3fff1fa07e998e86f7f7a27ae3";
        let sha1234 = "03ac674216f3e15c761ee1a5e255f067953623c8b388b4459e13f978d7c846f4";

        // 1. obfuscation is not set.
        f("", &[&[("ip", "123"), ("instance", "1234")]], &[&[("ip", "123"), ("instance", "1234")]]);
        // 1. obfuscation is set for another rwctx.
        f(",ip", &[&[("ip", "123"), ("instance", "1234")]], &[&[("ip", "123"), ("instance", "1234")]]);
        // 2. obfuscate the value of "ip" label
        f("ip", &[&[("ip", "123"), ("instance", "1234")]], &[&[("ip", sha123), ("instance", "1234")]]);
        // 3. obfuscate the values of "ip" and "instance"
        f(
            "ip^^instance",
            &[&[("ip", "123"), ("instance", "1234")], &[("job", "123")]],
            &[&[("ip", sha123), ("instance", sha1234)], &[("job", "123")]],
        );
        // 4. duplicate label names in config must produce single SHA-256, not double
        f("ip^^ip", &[&[("ip", "123")]], &[&[("ip", sha123)]]);
    }

    #[test]
    fn label_names_per_url() {
        let flag = ArrayString::parse("job^^instance,ip,").unwrap();
        assert_eq!(parse_label_names(flag.get_optional_arg(0)), ["job", "instance"]);
        assert_eq!(parse_label_names(flag.get_optional_arg(1)), ["ip"]);
        assert!(parse_label_names(flag.get_optional_arg(2)).is_empty());
    }
}
