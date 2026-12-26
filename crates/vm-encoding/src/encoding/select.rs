//! Picks the zstd frame for a block of varints.
//!
//! Go compresses every block with the zstd level derived from the number of items. That finds matches, which do not
//! pay off on noisy data: a short match replaces literals that take 1-3 bits each, while the match itself needs
//! about `log2(offset)` bits plus the codes for the literal length, match length and offset. Such matches make the
//! block bigger *and* slower to compress and decompress than Huffman-coded literals alone.
//!
//! The rule: [`has_useful_matches`] looks for matches, which save more bits than they cost.
//! - No such matches: store a frame with literals only. This is the common case for real-world gauges.
//! - Otherwise compress with the level used by Go, and keep the smaller frame of the two.
//! - Blocks that contain many multi-byte varints, are small, are close to random bytes or consist of parts with
//!   different statistics always take the second way, since the estimate isn't reliable for them or doesn't save time.
//!
//! So the result is never bigger than the one from Go in the last two cases by construction. The first case relies
//! on the estimate, which is deliberately biased towards trying the level used by Go.
use std::cell::RefCell;

use super::compress::count_compressed_block;
use super::get_compress_level;
use crate::zstd;

/// Fixed-point scale for costs in bits.
const BIT: u32 = 16;

/// Estimated cost of a match in addition to `log2(offset)`: entropy-coded literal length, match length and offset
/// codes plus their extra bits. Real matches at zstd levels 1-5 cost about the same.
const MATCH_COST: u32 = 10 * BIT;

/// Estimated cost of a match with the same offset as the previous one.
const REPEATED_MATCH_COST: u32 = 5 * BIT;

/// Bytes of multi-byte varints depend on each other: for example, values with zeros in lower bits share the leading
/// bytes. Matches benefit from this in ways the estimate doesn't see, so literals alone are considered only for blocks
/// with up to one extra byte per this number of items.
const MAX_EXTRA_BYTES_SHARE: usize = 8;

/// Smaller blocks are always compressed in both ways, since the estimate isn't precise enough for them: it ignores
/// headers and tables. In addition, zstd splits literals into 4 streams starting from 256 bytes, which costs 6 bytes,
/// so a few otherwise useless matches pay off slightly above this size.
const MIN_PREDICTABLE_SIZE: usize = 320;

/// Blocks with at least this number of bits per byte are compressed by the level used by Go without looking
/// for matches first. There are nearly no coincidental matches in such blocks, so zstd quickly skips over them
/// and generates literals on its own.
const NOISE_BYTE_COST: u32 = 6 * BIT;

/// The distance after which the position in the hash table may be replaced by the position of another word.
const MIN_SLOT_AGE: usize = 8;

const MIN_HASH_BITS: u32 = 10;
const MAX_HASH_BITS: u32 = 12;

/// The minimum length of matches to look for, depending on the entropy of the block.
const MIN_MATCH: usize = 4;
const MAX_MIN_MATCH: usize = 8;

thread_local! {
    /// Maps hashes to positions of the last sequence with the given hash.
    static HASH_TABLE: RefCell<[u32; 1 << MAX_HASH_BITS]> = const { RefCell::new([0; 1 << MAX_HASH_BITS]) };
}

/// Appends compressed `varints` to `dst` and returns true.
///
/// Returns false and leaves `dst` untouched if the compression doesn't help.
/// `items_count` is the number of items in the block.
pub(super) fn compress_varints(dst: &mut Vec<u8>, varints: &[u8], items_count: usize) -> bool {
    let start = dst.len();
    compress_smallest(dst, varints, items_count);
    let size = dst.len() - start;
    count_compressed_block(varints.len(), size);
    if size as f64 > 0.9 * varints.len() as f64 {
        // Plain data is faster to read.
        dst.truncate(start);
        return false;
    }
    true
}

fn compress_smallest(dst: &mut Vec<u8>, varints: &[u8], items_count: usize) {
    let start = dst.len();
    let stats = LiteralStats::new(varints);
    let has_short_varints = varints.len() <= items_count + items_count / MAX_EXTRA_BYTES_SHARE;
    if varints.len() >= MIN_PREDICTABLE_SIZE
        && has_short_varints
        && stats.byte_cost(varints.len()) < NOISE_BYTE_COST
        && stats.is_uniform
        && !has_useful_matches(varints, &stats)
        && zstd::compress_literals(dst, varints).is_some()
    {
        return;
    }
    zstd::compress_level(dst, varints, get_compress_level(items_count));
    let level_size = dst.len() - start;
    if stats.byte_cost(varints.len()) >= NOISE_BYTE_COST || level_size as u64 <= stats.total_cost / u64::from(8 * BIT) {
        // Literals cannot be noticeably smaller: Huffman coding does not beat the entropy.
        return;
    }
    if let Some(literals_size) = zstd::compress_literals(dst, varints) {
        if literals_size < level_size {
            dst.copy_within(start + level_size.., start);
            dst.truncate(start + literals_size);
        } else {
            dst.truncate(start + level_size);
        }
    }
}

/// Order-0 statistics of the block.
struct LiteralStats {
    /// The cost of every byte value in `1/BIT` bits.
    costs: [u32; 256],
    /// The cost of all the literals in `1/BIT` bits.
    total_cost: u64,
    /// Whether all the parts of the block have similar distribution of bytes.
    ///
    /// Otherwise literals would better have a separate Huffman table per part. Zstd levels benefit from
    /// such blocks even without useful matches, since matches replace literals from low-entropy parts mostly.
    is_uniform: bool,
}

impl LiteralStats {
    fn new(b: &[u8]) -> Self {
        let parts = histograms(b);
        let counts: [u32; 256] = std::array::from_fn(|x| parts.iter().map(|part| part[x]).sum());
        // Usually only a few byte values are used, so do not waste time on others.
        let used = counts.iter().rposition(|&n| n > 0).map_or(0, |max| max + 1);
        let mut costs = [0; 256];
        let total_cost = byte_costs(&mut costs[..used], &counts[..used]);
        let separate_cost: u64 = parts.iter().map(|part| byte_costs(&mut [0; 256][..used], &part[..used])).sum();
        // Every byte value needs a place in additional tables.
        let distinct = parts.iter().flat_map(|part| &part[..used]).filter(|&&n| n > 0).count() as u64;
        let is_uniform = separate_cost + distinct * u64::from(BIT) + total_cost / 64 >= total_cost;
        Self { costs, total_cost, is_uniform }
    }

    /// The average cost of a literal in `1/BIT` bits for the block with `len` bytes.
    fn byte_cost(&self, len: usize) -> u32 {
        (self.total_cost / len as u64) as u32
    }
}

/// Fills `costs` with the cost of every byte value in `1/BIT` bits for the given number of its occurrences.
///
/// Returns the total cost of all the bytes.
fn byte_costs(costs: &mut [u32], counts: &[u32]) -> u64 {
    let total_log2 = log2(counts.iter().sum::<u32>().max(1));
    let mut total_cost = 0;
    for (cost, &n) in costs.iter_mut().zip(counts) {
        if n > 0 {
            // Huffman codes take at least one bit.
            *cost = (total_log2 - log2(n)).max(BIT);
            total_cost += u64::from(n) * u64::from(*cost);
        }
    }
    total_cost
}

/// Counts byte values in every quarter of `b`.
///
/// Quarters are processed simultaneously, since this avoids store-to-load stalls on repeated bytes.
fn histograms(b: &[u8]) -> [[u32; 256]; 4] {
    let mut tables = [[0; 256]; 4];
    let (quarters, tail) = b.split_at(b.len() / 4 * 4);
    let (first, second) = quarters.split_at(quarters.len() / 2);
    let (q0, q1) = first.split_at(first.len() / 2);
    let (q2, q3) = second.split_at(second.len() / 2);
    for (((&x0, &x1), &x2), &x3) in q0.iter().zip(q1).zip(q2).zip(q3) {
        tables[0][usize::from(x0)] += 1;
        tables[1][usize::from(x1)] += 1;
        tables[2][usize::from(x2)] += 1;
        tables[3][usize::from(x3)] += 1;
    }
    for &x in tail {
        tables[3][usize::from(x)] += 1;
    }
    tables
}

/// Returns approximate `log2(n) * BIT` for non-zero `n`. The error is below 0.15 bits.
#[inline]
fn log2(n: u32) -> u32 {
    let exp = n.ilog2();
    // Linear interpolation between powers of two.
    let fraction = ((u64::from(n) * u64::from(BIT)) >> exp) as u32 - BIT;
    exp * BIT + fraction
}

/// Returns true if `b` contains matches, which may make the frame noticeably smaller.
fn has_useful_matches(b: &[u8], stats: &LiteralStats) -> bool {
    let byte_cost = stats.byte_cost(b.len());
    // Coincidental matches in low-entropy noise look slightly useful, since the best of them are picked. They make
    // real frames bigger, so ignore small gains. Such matches are rare in blocks with higher entropy, where a few
    // useful matches may already pay off. The thresholds are chosen by comparing the sizes of real frames for
    // random blocks, see the tests.
    let threshold = if byte_cost < 4 * BIT { stats.total_cost / 192 } else { 0 };
    // Matches shorter than MATCH_COST cannot be useful, so do not waste time on them.
    let min_match = (16 * BIT).div_ceil(byte_cost.max(1)) as usize;
    let min_match = min_match.clamp(MIN_MATCH, MAX_MIN_MATCH);
    HASH_TABLE.with_borrow_mut(|table| estimate_gain(b, stats, table, min_match, threshold) > threshold)
}

struct Match {
    offset: usize,
    /// The position after the match.
    end: usize,
}

/// Returns how many `1/BIT` bits are saved by matches of at least `min_match` bytes.
///
/// Stops as soon as the result exceeds `limit`.
fn estimate_gain(
    b: &[u8],
    stats: &LiteralStats,
    table: &mut [u32; 1 << MAX_HASH_BITS],
    min_match: usize,
    limit: u64,
) -> u64 {
    // Leave some free space in small tables.
    let hash_bits = (b.len().ilog2() + 2).clamp(MIN_HASH_BITS, MAX_HASH_BITS);
    let table = &mut table[..1 << hash_bits];
    table.fill(0);
    let unused_bits = 64 - 8 * min_match as u32;
    let mut gain = 0;
    let mut last = Match { offset: 0, end: 0 };
    // Positions before `end` are already covered by the last useful match.
    let mut end = 0;
    for (i, window) in b.windows(8).enumerate() {
        let word = load_u64(window) << unused_bits;
        let slot = &mut table[hash(word, hash_bits)];
        let prev = *slot as usize;
        // The initial zero in the table is harmless: it is a valid position, which is compared like any other.
        let is_match = load_u64(&b[prev..]) << unused_bits == word && prev < i;
        // Keep recent positions of other words. Otherwise two words from data with a short period
        // would evict each other all the time if they share the slot.
        *slot = if is_match || i - prev >= MIN_SLOT_AGE { i as u32 } else { prev as u32 };
        if !is_match || i < end {
            continue;
        }
        let common = min_match + common_prefix_len(&b[prev + min_match..], &b[i + min_match..]);
        let saved: u32 = b[i..i + common].iter().map(|&x| stats.costs[usize::from(x)]).sum();
        let offset = i - prev;
        // Zstd stores repeated offsets in a fraction of the space.
        // The same match shifted by a few bytes isn't a repeated one.
        let cost = if offset == last.offset && i >= last.end {
            REPEATED_MATCH_COST
        } else {
            MATCH_COST + (offset as u32 + 3).ilog2() * BIT
        };
        last = Match { offset, end: i + common };
        if saved > cost {
            gain += u64::from(saved - cost);
            if gain > limit {
                break;
            }
            end = i + common;
        }
    }
    gain
}

/// Mixes both halves of the product, since the upper one alone is similar for all the words from periodic data.
#[inline(always)]
fn hash(word: u64, bits: u32) -> usize {
    let product = u128::from(word) * 0x9E37_79B1_85EB_CA87;
    (((product >> 64) as u64 ^ product as u64) >> (64 - bits)) as usize
}

/// Returns the first 8 bytes of `b`, or zero if `b` is shorter.
#[inline(always)]
fn load_u64(b: &[u8]) -> u64 {
    b.first_chunk().map_or(0, |word| u64::from_le_bytes(*word))
}

fn common_prefix_len(a: &[u8], b: &[u8]) -> usize {
    let mut len = 0;
    for (x, y) in a.as_chunks::<8>().0.iter().zip(b.as_chunks::<8>().0) {
        let diff = u64::from_le_bytes(*x) ^ u64::from_le_bytes(*y);
        if diff != 0 {
            return len + diff.trailing_zeros() as usize / 8;
        }
        len += 8;
    }
    len + a[len..].iter().zip(&b[len..]).take_while(|(x, y)| x == y).count()
}

#[cfg(test)]
mod tests;
