//! `lib/leveledbytebufferpool`: pools of byte buffers leveled by capacity.
//!
//! `POOLS[0]` holds capacities up to 256, `POOLS[n]` capacities from `2^(n+7)+1` to `2^(n+8)`.
//! The last pool also serves bigger requests, but buffers above its capacity aren't kept.
use crate::bytesutil::ByteBuffer;
use crate::pool::Pool;

const LEVELS: usize = 10;

static POOLS: [Pool<ByteBuffer>; LEVELS] = [const { Pool::new(64) }; LEVELS];

/// Returns an empty byte buffer able to hold at least `data_len` bytes.
pub fn get(data_len: usize) -> ByteBuffer {
    let (id, capacity_needed) = pool_id_and_capacity(data_len);
    for pool in POOLS.iter().skip(id).take(2) {
        if let Some(mut bb) = pool.get() {
            // The last level also serves requests bigger than its capacity.
            bb.b.reserve(data_len);
            return bb;
        }
    }
    ByteBuffer { b: Vec::with_capacity(capacity_needed.max(data_len)) }
}

/// Returns `bb` to the pool.
pub fn put(mut bb: ByteBuffer) {
    let capacity = bb.b.capacity();
    let (id, pool_capacity) = pool_id_and_capacity(capacity);
    if capacity <= pool_capacity {
        bb.reset();
        POOLS[id].put(bb);
    }
}

fn pool_id_and_capacity(size: usize) -> (usize, usize) {
    let size = size.saturating_sub(1) >> 8;
    let id = ((usize::BITS - size.leading_zeros()) as usize).min(LEVELS - 1);
    (id, 1 << (id + 8))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::slicesutil;

    #[test]
    fn get_put_concurrent() {
        let start = Instant::now();
        std::thread::scope(|s| {
            for _ in 0..10 {
                s.spawn(|| {
                    for capacity in -1i64..100 {
                        let mut bb = get(capacity.max(0) as usize);
                        assert_eq!(bb.b.len(), 0, "len(bb.b) must be zero");
                        let capacity = capacity.max(0) as usize;
                        let n = bb.b.len() + capacity;
                        slicesutil::set_length(&mut bb.b, n);
                        put(bb);
                    }
                });
            }
        });
        assert!(start.elapsed() < Duration::from_secs(10), "timeout");
    }
}
