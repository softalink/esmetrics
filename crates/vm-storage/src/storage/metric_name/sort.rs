//! Canonical order of tags.
use std::borrow::Cow;

use super::MetricName;

/// Returns the sort key for job-like and instance-like tags. Do not change values!
fn common_tag_key(key: &[u8]) -> Option<&'static [u8]> {
    // The first letter may be in upper case.
    let mut buf = [0; 11];
    let lower = buf.get_mut(..key.len())?;
    lower.copy_from_slice(key);
    let is_upper = key.first()?.is_ascii_uppercase();
    lower[0].make_ascii_lowercase();
    Some(match &*lower {
        // job-like tags must go first in tags. This should improve data locality.
        // They start with \x00\x00.
        b"namespace" => b"\x00\x00\x00",
        b"ns" => b"\x00\x00\x01",
        b"datacenter" => b"\x00\x00\x08",
        b"dc" => b"\x00\x00\x09",
        b"environment" => b"\x00\x00\x0c",
        b"env" => b"\x00\x00\x0d",
        b"cluster" => b"\x00\x00\x10",
        b"service" => b"\x00\x00\x18",
        b"job" => b"\x00\x00\x20",
        b"model" => b"\x00\x00\x28",
        b"type" => b"\x00\x00\x30",
        b"sensor_type" => b"\x00\x00\x38",
        // The only name which starts with an upper-case letter; it has no lower-case variant.
        b"sensorType" if is_upper => b"\x00\x00\x38",
        b"db" => b"\x00\x00\x40",

        // instance-like tags must go second in tags. This should improve data locality.
        // They start with \x00\x01.
        b"instance" => b"\x00\x01\x00",
        b"host" => b"\x00\x01\x08",
        b"server" => b"\x00\x01\x10",
        b"pod" => b"\x00\x01\x18",
        b"node" => b"\x00\x01\x20",
        b"device" => b"\x00\x01\x28",
        b"tenant" => b"\x00\x01\x30",
        b"client" => b"\x00\x01\x38",
        b"name" => b"\x00\x01\x40",
        b"measurement" => b"\x00\x01\x48",
        _ => return None,
    })
}

impl MetricName {
    /// Sorts tags to canonical form needed for storing in the index.
    ///
    /// It moves job-like tags to the beginning, and then instance-like tags. This guarantees that indexdb entries
    /// for the same (job, instance) are located close to each other on disk. This reduces disk seeks and disk
    /// read IO when metrics for a particular job and/or instance are read from the disk.
    ///
    /// The function also de-duplicates tags with identical keys. The last tag value for duplicate tags wins.
    ///
    /// Tags sorting is quite slow, so try avoiding it by caching names with sorted tags.
    pub fn sort_tags(&mut self) {
        // The stable sort preserves the order of tags with duplicate keys.
        self.tags.sort_by_cached_key(|tag| match common_tag_key(&tag.key) {
            Some(key) => Cow::Borrowed(key),
            None => Cow::Owned(tag.key.clone()),
        });
        self.tags.dedup_by(|next, prev| {
            let is_duplicate = next.key == prev.key;
            if is_duplicate {
                std::mem::swap(&mut prev.value, &mut next.value);
            }
            is_duplicate
        });
    }
}

#[cfg(test)]
mod tests {
    use super::common_tag_key;

    #[test]
    fn common_tag_keys_with_upper_case() {
        for (key, want) in [
            ("job", Some(&b"\x00\x00\x20"[..])),
            ("Job", Some(b"\x00\x00\x20")),
            ("JOB", None),
            ("sensor_type", Some(b"\x00\x00\x38")),
            ("Sensor_type", Some(b"\x00\x00\x38")),
            ("SensorType", Some(b"\x00\x00\x38")),
            ("sensorType", None),
            ("Measurement", Some(b"\x00\x01\x48")),
            ("environments", None),
            ("", None),
        ] {
            assert_eq!(common_tag_key(key.as_bytes()), want, "{key}");
        }
    }
}
