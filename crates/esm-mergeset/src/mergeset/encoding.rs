//! Blocks of items and their encoding.
use std::cell::RefCell;
use std::fmt::Write;

use anyhow::{Context, Result, bail, ensure};
use esm_cache::blockcache;
use esm_encoding::encoding;
use esm_runtime::panicf;

#[cfg(test)]
mod tests;

/// The maximum size of the data in an [`InmemoryBlock`]. It must fit the CPU cache.
pub(super) const MAX_INMEMORY_BLOCK_SIZE: usize = 64 * 1024;

/// The initial capacities of a block. They double up to exactly [`MAX_INMEMORY_BLOCK_SIZE`].
const MIN_BLOCK_DATA_CAPACITY: usize = 4 * 1024;
const MIN_BLOCK_ITEMS_CAPACITY: usize = 32;

/// A single item stored in a mergeset, as a range in the data of its block.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Item {
    /// The start offset of the item in the data.
    pub start: u32,
    /// The end offset of the item in the data.
    pub end: u32,
}

impl Item {
    /// The contents of the item in `data`.
    #[inline]
    pub fn bytes(self, data: &[u8]) -> &[u8] {
        &data[self.start as usize..self.end as usize]
    }

    /// The contents of the item without the first `prefix_len` bytes.
    #[inline]
    fn suffix(self, data: &[u8], prefix_len: usize) -> &[u8] {
        &data[self.start as usize + prefix_len..self.end as usize]
    }

    /// Appends `x` to `data` and returns the resulting item.
    #[inline]
    pub(super) fn append(data: &mut Vec<u8>, x: &[u8]) -> Self {
        let start = data.len() as u32;
        data.extend_from_slice(x);
        Self { start, end: data.len() as u32 }
    }
}

/// The length of the common prefix of `a` and `b`.
#[inline]
pub(super) fn common_prefix_len(a: &[u8], b: &[u8]) -> usize {
    let mut n = 0;
    for (x, y) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0) {
        let diff = u64::from_le_bytes(*x) ^ u64::from_le_bytes(*y);
        if diff != 0 {
            return n + (diff.trailing_zeros() / 8) as usize;
        }
        n += 8;
    }
    n + a[n..].iter().zip(&b[n..]).take_while(|(x, y)| x == y).count()
}

/// How the data of a block is encoded.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum MarshalType {
    #[default]
    Plain = 0,
    Zstd = 1,
}

impl TryFrom<u8> for MarshalType {
    type Error = anyhow::Error;

    fn try_from(mt: u8) -> Result<Self> {
        match mt {
            0 => Ok(Self::Plain),
            1 => Ok(Self::Zstd),
            _ => bail!("marshalType must be in the range [0..1]; got {mt}"),
        }
    }
}

/// An encoded block as it is stored on disk.
#[derive(Default)]
pub(super) struct StorageBlock {
    pub(super) items_data: Vec<u8>,
    pub(super) lens_data: Vec<u8>,
}

/// Temporary buffers for encoding, decoding and sorting blocks.
#[derive(Default)]
struct Scratch {
    buf: Vec<u8>,
    xs: Vec<u64>,
    prefix_lens: Vec<u64>,
    sort_keys: Vec<(u64, Item)>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = RefCell::default();
}

/// A block of decoded items.
#[derive(Debug, Default)]
pub(super) struct InmemoryBlock {
    /// The common prefix of all the items.
    pub(super) common_prefix: Vec<u8>,
    /// The source data for `items`.
    pub(super) data: Vec<u8>,
    /// Every item includes the common prefix.
    pub(super) items: Vec<Item>,
}

impl blockcache::Block for InmemoryBlock {
    fn size_bytes(&self) -> usize {
        size_of::<Self>()
            + self.common_prefix.capacity()
            + self.data.capacity()
            + self.items.capacity() * size_of::<Item>()
    }
}

impl InmemoryBlock {
    pub(super) fn reset(&mut self) {
        self.common_prefix.clear();
        self.data.clear();
        self.items.clear();
    }

    /// The item at index `i`.
    #[inline]
    pub(super) fn item(&self, i: usize) -> &[u8] {
        self.items[i].bytes(&self.data)
    }

    /// The first and the last items. The block must not be empty.
    pub(super) fn bounds(&self) -> (&[u8], &[u8]) {
        (self.item(0), self.item(self.items.len() - 1))
    }

    /// Adds `x` to the end of the block. Returns false if `x` doesn't fit into the block.
    #[inline]
    pub(super) fn add(&mut self, x: &[u8]) -> bool {
        if x.len() + self.data.len() > MAX_INMEMORY_BLOCK_SIZE {
            return false;
        }
        if self.data.capacity() == 0 {
            // Start small: many blocks are flushed long before they become full.
            self.data.reserve_exact(MIN_BLOCK_DATA_CAPACITY);
            self.items.reserve_exact(MIN_BLOCK_ITEMS_CAPACITY);
        }
        self.items.push(Item::append(&mut self.data, x));
        true
    }

    pub(super) fn is_sorted(&self) -> bool {
        self.items.is_sorted_by(|a, b| a.bytes(&self.data) <= b.bytes(&self.data))
    }

    /// Sorts the items and updates the common prefix.
    pub(super) fn sort_items(&mut self) {
        if self.is_sorted() {
            self.update_common_prefix_sorted();
            return;
        }
        self.update_common_prefix_unsorted();
        let (data, cp_len) = (&self.data, self.common_prefix.len());
        SCRATCH.with_borrow_mut(|scratch| {
            // Comparing integers made of the first bytes avoids most of the random accesses to data.
            let keys = &mut scratch.sort_keys;
            keys.clear();
            keys.extend(self.items.iter().map(|&it| (sort_key(it.suffix(data, cp_len)), it)));
            keys.sort_unstable_by(|(a_key, a), (b_key, b)| {
                a_key.cmp(b_key).then_with(|| a.suffix(data, cp_len).cmp(b.suffix(data, cp_len)))
            });
            self.items.clear();
            self.items.extend(keys.iter().map(|&(_, it)| it));
        });
    }

    fn update_common_prefix_sorted(&mut self) {
        self.common_prefix.clear();
        if self.items.len() <= 1 {
            // Duplicating a single item into the common prefix would only increase the block header size.
            return;
        }
        let first = self.items[0].bytes(&self.data);
        let last = self.items[self.items.len() - 1].bytes(&self.data);
        self.common_prefix.extend_from_slice(&first[..common_prefix_len(first, last)]);
    }

    fn update_common_prefix_unsorted(&mut self) {
        self.common_prefix.clear();
        let Some((first, rest)) = self.items.split_first() else { return };
        let mut cp = first.bytes(&self.data);
        for it in rest {
            cp = &cp[..common_prefix_len(cp, it.bytes(&self.data))];
            if cp.is_empty() {
                return;
            }
        }
        self.common_prefix.extend_from_slice(cp);
    }

    /// Updates the common prefix and marshals the sorted items to `sb`.
    ///
    /// The caller stores the first item and the common prefix in the block header.
    pub(super) fn marshal_sorted_data(&mut self, sb: &mut StorageBlock, compress_level: i32) -> MarshalType {
        if cfg!(debug_assertions) && !self.is_sorted() {
            panicf!("BUG: {} items must be sorted; items:\n{}", self.items.len(), self.debug_items_string());
        }
        self.update_common_prefix_sorted();
        self.marshal_data(sb, compress_level)
    }

    pub(super) fn debug_items_string(&self) -> String {
        let mut s = String::new();
        let mut prev: &[u8] = &[];
        for i in 0..self.items.len() {
            let item = self.item(i);
            if item < prev {
                s.push_str("!!! the next item is smaller than the previous item !!!\n");
            }
            let _ = writeln!(s, "{i:05} {}", hex_upper(item));
            prev = item;
        }
        s
    }

    /// The items must be sorted and the common prefix must be up to date.
    fn marshal_data(&self, sb: &mut StorageBlock, compress_level: i32) -> MarshalType {
        let (data, items, cp_len) = (&self.data, &self.items, self.common_prefix.len());
        let Some((first, rest)) = items.split_first() else {
            panicf!("BUG: inmemoryBlock.marshalData must be called on non-empty blocks only");
        };
        // prepareBlock may leave unused data, so it can't be assumed that items cover all of it.
        let payload_len = data.len().saturating_sub(cp_len * items.len());
        if payload_len < 64 || rest.is_empty() {
            // Plain encoding is cheaper for small blocks.
            self.marshal_data_plain(sb);
            return MarshalType::Plain;
        }

        SCRATCH.with_borrow_mut(|Scratch { buf, xs, .. }| {
            // Items without the prefixes shared with the previous item.
            buf.clear();
            xs.clear();
            let mut prev_item = first.suffix(data, cp_len);
            let mut prev_prefix_len = 0;
            for it in rest {
                let item = it.suffix(data, cp_len);
                let prefix_len = common_prefix_len(prev_item, item);
                buf.extend_from_slice(&item[prefix_len..]);
                xs.push((prefix_len ^ prev_prefix_len) as u64);
                prev_item = item;
                prev_prefix_len = prefix_len;
            }
            sb.items_data.clear();
            encoding::compress_zstd_level(&mut sb.items_data, buf, compress_level);

            // The lengths of the prefixes and the items.
            let mut prev_len = first.end - first.start - cp_len as u32;
            xs.extend(rest.iter().map(|it| {
                let len = it.end - it.start - cp_len as u32;
                u64::from(len ^ std::mem::replace(&mut prev_len, len))
            }));
            buf.clear();
            encoding::marshal_var_uint64s(buf, xs);
            sb.lens_data.clear();
            encoding::compress_zstd_level(&mut sb.lens_data, buf, compress_level);
        });

        if sb.items_data.len() as f64 > 0.9 * payload_len as f64 {
            // Bad compression rate. Plain encoding is cheaper.
            self.marshal_data_plain(sb);
            return MarshalType::Plain;
        }
        MarshalType::Zstd
    }

    fn marshal_data_plain(&self, sb: &mut StorageBlock) {
        let cp_len = self.common_prefix.len();
        sb.items_data.clear();
        sb.lens_data.clear();
        // The first item is stored in the block header.
        for it in &self.items[1..] {
            let suffix = it.suffix(&self.data, cp_len);
            sb.items_data.extend_from_slice(suffix);
            encoding::marshal_uint64(&mut sb.lens_data, suffix.len() as u64);
        }
    }

    /// Initializes the block with a single item.
    pub(super) fn unmarshal_single_item(&mut self, common_prefix: &[u8], first_item: &[u8], mt: MarshalType) {
        if mt != MarshalType::Plain {
            panicf!("BUG: single item block must be always encoded with TypePlain");
        }
        self.reset();
        self.common_prefix.extend_from_slice(common_prefix);
        self.data.reserve_exact(first_item.len());
        self.items.push(Item::append(&mut self.data, first_item));
    }

    /// Decodes `items_count` sorted items from `sb`.
    pub(super) fn unmarshal_data(
        &mut self,
        sb: &StorageBlock,
        first_item: &[u8],
        common_prefix: &[u8],
        items_count: u32,
        mt: MarshalType,
    ) -> Result<()> {
        self.reset();
        if items_count == 0 {
            panicf!("BUG: cannot unmarshal zero items");
        }
        ensure!(
            first_item.starts_with(common_prefix),
            "firstItem={} doesn't start with commonPrefix={}",
            hex_upper(first_item),
            hex_upper(common_prefix)
        );
        self.common_prefix.extend_from_slice(common_prefix);
        let items_count = items_count as usize;
        match mt {
            MarshalType::Plain => {
                self.unmarshal_data_plain(sb, first_item, items_count).context("cannot unmarshal plain data")?;
                if !self.is_sorted() {
                    bail!("plain data block contains unsorted items; items:\n{}", self.debug_items_string());
                }
                Ok(())
            }
            MarshalType::Zstd => {
                SCRATCH.with_borrow_mut(|scratch| self.unmarshal_data_zstd(scratch, sb, first_item, items_count))
            }
        }
    }

    /// Reserves the exact amount of memory, since the block isn't going to grow and may be cached.
    fn reserve_decoded(&mut self, data_len: usize, items_count: usize) -> Result<()> {
        ensure!(u32::try_from(data_len).is_ok(), "too big block data: {data_len} bytes");
        self.data.reserve_exact(data_len);
        self.items.reserve_exact(items_count);
        Ok(())
    }

    fn unmarshal_data_zstd(
        &mut self,
        scratch: &mut Scratch,
        sb: &StorageBlock,
        first_item: &[u8],
        items_count: usize,
    ) -> Result<()> {
        let Scratch { buf, xs, prefix_lens, .. } = scratch;
        let cp_len = self.common_prefix.len();
        let n = items_count - 1;

        // Prefix lengths and item lengths.
        buf.clear();
        encoding::decompress_zstd(buf, &sb.lens_data).context("cannot decompress lensData")?;
        // Every length occupies at least a byte. This prevents huge allocations on corrupted data.
        ensure!(buf.len() >= 2 * n, "too short lensData for {items_count} items: {} bytes", buf.len());
        prefix_lens.resize(n, 0);
        let tail =
            encoding::unmarshal_var_uint64s(prefix_lens, buf).context("cannot unmarshal prefixLens from lensData")?;
        xs.resize(n, 0);
        let tail = encoding::unmarshal_var_uint64s(xs, tail).context("cannot unmarshal lens from lensData")?;
        if !tail.is_empty() {
            bail!(
                "unexpected tail left unmarshaling {items_count} lens; tail size={}; contents={}",
                tail.len(),
                hex_upper(tail)
            );
        }
        let mut item_len = (first_item.len() - cp_len) as u64;
        let mut data_len = first_item.len() as u64;
        for x in xs.iter_mut() {
            item_len ^= *x;
            *x = item_len;
            data_len = data_len.saturating_add(item_len).saturating_add(cp_len as u64);
        }

        buf.clear();
        encoding::decompress_zstd(buf, &sb.items_data).context("cannot decompress itemsData")?;
        self.reserve_decoded(usize::try_from(data_len)?, items_count)?;
        let (data, items) = (&mut self.data, &mut self.items);
        items.push(Item::append(data, first_item));
        let mut b = buf.as_slice();
        let mut prefix_len = 0;
        let mut prev_start = 0;
        for (&x, &item_len) in prefix_lens.iter().zip(xs.iter()) {
            prefix_len ^= x;
            ensure!(prefix_len <= item_len, "prefixLen={prefix_len} exceeds itemLen={item_len}");
            let suffix_len = item_len - prefix_len;
            if (b.len() as u64) < suffix_len {
                bail!(
                    "not enough data for decoding item from itemsData; want {suffix_len} bytes; remained {} bytes",
                    b.len()
                );
            }
            let start = data.len();
            let prev_len = start - prev_start - cp_len;
            ensure!(prefix_len <= prev_len as u64, "prefixLen cannot exceed {prev_len}; got {prefix_len}");
            let (suffix, tail) = b.split_at(suffix_len as usize);
            b = tail;
            // The common prefix and the shared prefix are adjacent in the previous item.
            let shared_end = prev_start + cp_len + prefix_len as usize;
            // The items are equal up to shared_end, so it is enough to compare the rest.
            if suffix < &data[shared_end..start] {
                bail!(
                    "decoded data block contains unsorted items; item #{} is smaller than the previous one",
                    items.len()
                );
            }
            data.extend_from_within(prev_start..shared_end);
            data.extend_from_slice(suffix);
            items.push(Item { start: start as u32, end: data.len() as u32 });
            prev_start = start;
        }
        ensure!(b.is_empty(), "unexpected tail left after itemsData with len {}", b.len());
        Ok(())
    }

    fn unmarshal_data_plain(&mut self, sb: &StorageBlock, first_item: &[u8], items_count: usize) -> Result<()> {
        let n = items_count - 1;
        ensure!(
            sb.lens_data.len() == 8 * n,
            "unexpected lensData size for {items_count} items; got {} bytes; want {} bytes",
            sb.lens_data.len(),
            8 * n
        );
        self.reserve_decoded(first_item.len() + sb.items_data.len() + self.common_prefix.len() * n, items_count)?;
        self.items.push(Item::append(&mut self.data, first_item));
        let mut b = sb.items_data.as_slice();
        for len in sb.lens_data.as_chunks::<8>().0 {
            let item_len = encoding::unmarshal_uint64(len);
            if (b.len() as u64) < item_len {
                bail!(
                    "not enough data for decoding item from itemsData; want {item_len} bytes; remained {} bytes",
                    b.len()
                );
            }
            let (suffix, tail) = b.split_at(item_len as usize);
            b = tail;
            let start = self.data.len() as u32;
            self.data.extend_from_slice(&self.common_prefix);
            self.data.extend_from_slice(suffix);
            self.items.push(Item { start, end: self.data.len() as u32 });
        }
        ensure!(b.is_empty(), "unexpected tail left after itemsData with len {}", b.len());
        Ok(())
    }

    /// The index of the first item starting from `from` which isn't smaller than `k`.
    ///
    /// `cp_len` is the length of the prefix shared by `k` and all the items.
    pub(super) fn lower_bound(&self, from: usize, k: &[u8], cp_len: usize) -> usize {
        let suffix = &k[cp_len..];
        if self.items.get(from).is_none_or(|it| suffix <= it.suffix(&self.data, cp_len)) {
            // Fast path - the item is the first.
            return from;
        }
        // Unlike the branchless partition_point, this lets the CPU speculatively load the next items,
        // which usually aren't in the CPU cache.
        let (mut i, mut j) = (from + 1, self.items.len());
        while i < j {
            let h = i.midpoint(j);
            if self.items[h].suffix(&self.data, cp_len) < suffix {
                i = h + 1;
            } else {
                j = h;
            }
        }
        i
    }
}

/// The first 8 bytes of `x`, which order the same way as `x` does unless they are equal.
#[inline]
fn sort_key(x: &[u8]) -> u64 {
    if let Some(head) = x.first_chunk::<8>() {
        return u64::from_be_bytes(*head);
    }
    let mut head = [0; 8];
    head[..x.len()].copy_from_slice(x);
    u64::from_be_bytes(head)
}

/// Go's `%X`.
pub(super) fn hex_upper(b: &[u8]) -> String {
    b.iter().fold(String::with_capacity(2 * b.len()), |mut s, x| {
        let _ = write!(s, "{x:02X}");
        s
    })
}
