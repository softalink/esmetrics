//! The series found by a search, with the positions of their blocks.
use xxhash_rust::xxh64::xxh64;

use super::series_update::SeriesUpdates;

/// A run of adjacent blocks with the same metric id. It ends where the next one starts.
pub(super) struct Segment {
    pub(super) name_start: usize,
    pub(super) first_block: usize,
    /// The next segment of the same series; 0 if there is none.
    pub(super) next: u32,
}

/// The found series in the order of loading, which is important for sequential data reading.
#[derive(Default)]
pub(super) struct FoundSeries {
    pub(super) segments: Vec<Segment>,
    /// The first segments of the series. It is `None` if every segment is a series.
    pub(super) heads: Option<Vec<u32>>,
    /// The marshaled metric names of all the segments.
    pub(super) names: Vec<u8>,
    pub(super) blocks: usize,
    pub(super) samples: usize,
    /// The segments which don't belong to a series, but update it. It is `None` unless the query asks for updates.
    pub(super) updates: Option<SeriesUpdates>,
}

impl FoundSeries {
    pub(super) fn len(&self) -> usize {
        self.heads.as_ref().map_or(self.segments.len(), Vec::len)
    }

    pub(super) fn name(&self, segment: usize) -> &[u8] {
        let end = self.segments.get(segment + 1).map_or(self.names.len(), |s| s.name_start);
        &self.names[self.segments[segment].name_start..end]
    }

    /// Returns the segments of the series starting with the segment `head`.
    pub(super) fn linked_segments(&self, head: usize) -> impl Iterator<Item = usize> {
        std::iter::successors(Some(head), |&segment| match self.segments[segment].next {
            0 => None,
            next => Some(next as usize),
        })
    }

    /// Returns the blocks of the segment.
    pub(super) fn segment_blocks(&self, segment: usize) -> std::ops::Range<usize> {
        let end = self.segments.get(segment + 1).map_or(self.blocks, |s| s.first_block);
        self.segments[segment].first_block..end
    }

    /// Links the segments with the same name. They exist if the series was registered several
    /// times, for example in different partitions, with different metric ids.
    pub(super) fn link_segments(&mut self) {
        // The segments which no series starts with. It is empty if there are none.
        let mut is_tail = Vec::new();
        if let Some(updates) = &mut self.updates {
            updates.sort();
            is_tail.resize(self.segments.len(), false);
            updates.updates.iter().for_each(|u| is_tail[u.segment as usize] = true);
        }
        let mut hashes: Vec<(u64, u32)> = (0..self.segments.len())
            .filter(|&i| is_tail.get(i) != Some(&true))
            .map(|i| (xxh64(self.name(i), 0), i as u32))
            .collect();
        hashes.sort_unstable();
        for group in hashes.chunk_by(|a, b| a.0 == b.0).filter(|group| group.len() > 1) {
            is_tail.resize(self.segments.len(), false);
            for (i, &(_, segment)) in group.iter().enumerate() {
                let name = self.name(segment as usize);
                // The closest preceding segment with the same name is the current end of the list.
                let prev = group[..i].iter().rev().find(|&&(_, prev)| self.name(prev as usize) == name);
                if let Some(&(_, prev)) = prev {
                    self.segments[prev as usize].next = segment;
                    is_tail[segment as usize] = true;
                }
            }
        }
        if is_tail.contains(&true) {
            self.heads = Some((0..is_tail.len()).filter(|&i| !is_tail[i]).map(|i| i as u32).collect());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_segments_with_the_same_name() {
        let found = |names: &[&str]| {
            let mut found = FoundSeries::default();
            for (i, name) in names.iter().enumerate() {
                found.segments.push(Segment { name_start: found.names.len(), first_block: i, next: 0 });
                found.names.extend_from_slice(name.as_bytes());
            }
            found.link_segments();
            found
        };
        let nexts = |found: &FoundSeries| found.segments.iter().map(|s| s.next).collect::<Vec<_>>();

        let f = found(&["a", "b", "c"]);
        assert_eq!((f.len(), &f.heads, nexts(&f)), (3, &None, vec![0, 0, 0]));
        assert_eq!((f.name(0), f.name(2)), (&b"a"[..], &b"c"[..]));

        let f = found(&["a", "bb", "a", "c", "bb", "a"]);
        assert_eq!((f.len(), &f.heads, nexts(&f)), (3, &Some(vec![0, 1, 3]), vec![2, 4, 5, 0, 0, 0]));
        assert_eq!(found(&[]).len(), 0);
    }
}
