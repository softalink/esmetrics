//! `lib/fasttime`: the current Unix time in seconds.
//!
//! Go caches the value in a background goroutine. Here it is the coarse clock of
//! [`esm_runtime::clock`], which is as cheap and follows the fake clock in tests.

/// Returns the current unix timestamp in seconds.
#[inline]
pub fn unix_timestamp() -> u64 {
    esm_runtime::clock::coarse_secs()
}

/// Returns the number of days since the Unix epoch.
pub fn unix_date() -> u64 {
    unix_timestamp() / (24 * 3600)
}

/// Returns the number of hours since the Unix epoch.
pub fn unix_hour() -> u64 {
    unix_timestamp() / 3600
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    fn now() -> u64 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
    }

    #[test]
    fn unix_timestamp() {
        let expected = now();
        assert!(super::unix_timestamp().wrapping_sub(expected) <= 1);
    }

    #[test]
    fn unix_date() {
        let expected = now() / (24 * 3600);
        assert!(super::unix_date().wrapping_sub(expected) <= 1);
    }

    #[test]
    fn unix_hour() {
        let expected = now() / 3600;
        assert!(super::unix_hour().wrapping_sub(expected) <= 1);
    }
}
