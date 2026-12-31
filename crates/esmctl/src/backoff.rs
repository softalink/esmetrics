//! `app/vmctl/backoff`: retries with exponentially growing pauses.
use std::fmt;
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use esm_backup::Context;
use esm_runtime::gofmt::format_duration;
use esm_runtime::{counter, errorf};

counter!(RETRIES_TOTAL, "vmctl_backoff_retries_total");

/// An error returned on bad request.
///
/// As in Go, nothing but the tests returns it: the error of the importer for such responses is a different one with
/// the same text, so its requests are retried.
#[derive(Debug)]
pub struct BadRequest;

impl fmt::Display for BadRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("bad request")
    }
}

impl std::error::Error for BadRequest {}

/// Whether `err` was caused by canceling a [`Context`].
pub fn is_canceled(err: &anyhow::Error) -> bool {
    err.chain().any(|e| e.to_string() == "context canceled")
}

/// The params of the backoff policy.
#[derive(Clone, Debug)]
pub struct Backoff {
    retries: i64,
    factor: f64,
    min_duration: Duration,
}

impl Backoff {
    /// `min_duration` is in nanoseconds.
    pub fn new(retries: i64, factor: f64, min_duration: i64) -> Result<Backoff> {
        if retries <= 0 {
            bail!("number of backoff retries must be greater than 0");
        }
        if factor <= 1.0 {
            bail!("backoff retry factor must be greater than 1");
        }
        if min_duration <= 0 {
            bail!("backoff retry minimum duration must be greater than 0");
        }
        Ok(Backoff { retries, factor, min_duration: Duration::from_nanos(min_duration.unsigned_abs()) })
    }

    /// Calls `cb` until it succeeds or all the attempts are used. Returns the number of the failed attempts, also for
    /// errors.
    pub fn retry(&self, ctx: &Context, mut cb: impl FnMut() -> Result<()>) -> (u64, Result<()>) {
        let mut attempt = 0;
        for i in 0..self.retries {
            let Err(err) = cb() else { return (attempt, Ok(())) };
            if err.is::<BadRequest>() || is_canceled(&err) {
                errorf!("unrecoverable error: {:#}", err);
                return (attempt, Err(err)); // fail fast if not recoverable
            }
            attempt += 1;
            RETRIES_TOTAL.inc();
            // Go converts huge values to a negative duration, which doesn't wait. Waiting for ages is what they mean.
            let nanos = self.min_duration.as_nanos() as f64 * self.factor.powf(i as f64);
            let pause = Duration::from_nanos((nanos as u64).min(i64::MAX as u64));
            errorf!("got error: {:#} on attempt: {}; will retry in {}", err, attempt, format_duration(pause));
            if ctx.sleep(pause).is_err() {
                return (attempt, Err(err));
            }
        }
        (attempt, Err(anyhow!("execution failed after {} retry attempts", self.retries)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: i64 = 1_000_000;

    #[test]
    fn backoff_retry_failure() {
        let f = |factor: f64, retries: i64, cancel_ms: u64, cb: &dyn Fn() -> Result<()>, expected: u64| {
            let r = Backoff { retries, factor, min_duration: Duration::from_millis(10) };
            let ctx = Context::default();
            if cancel_ms != 0 {
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(cancel_ms));
                    ctx.cancel();
                });
            }
            let (attempts, result) = r.retry(&ctx, cb);
            assert!(result.is_err());
            assert_eq!(attempts, expected);
        };

        // return bad request
        f(0.0, 0, 0, &|| Err(BadRequest.into()), 0);
        // The case above doesn't reach the check of the error, as it has no retries.
        f(0.0, 3, 0, &|| Err(anyhow::Error::new(BadRequest).context("wrapped")), 0);

        // empty retries values
        f(
            0.0,
            0,
            0,
            &|| {
                std::thread::sleep(Duration::from_millis(100));
                Ok(())
            },
            0,
        );

        // all retries failed test
        f(
            0.1,
            5,
            0,
            &|| {
                std::thread::sleep(Duration::from_millis(5));
                bail!("got some error")
            },
            5,
        );

        // cancel context. Waits may take up to 16ms longer on Windows.
        let (cancel_ms, attempts) = if cfg!(windows) { (5, 1) } else { (40, 3) };
        f(1.7, 5, cancel_ms, &|| bail!("got some error"), attempts);
    }

    #[test]
    fn backoff_retry_success() {
        let r = Backoff { retries: 5, factor: 1.7, min_duration: Duration::from_millis(10) };

        // only one retry test
        let mut counter = 0;
        let (attempts, result) = r.retry(&Context::default(), || {
            loop {
                std::thread::sleep(Duration::from_millis(5));
                counter += 1;
                if counter % 2 == 0 {
                    bail!("got some error");
                }
                if counter % 3 == 0 {
                    return Ok(());
                }
            }
        });
        result.unwrap();
        assert_eq!(attempts, 1);
    }

    #[test]
    fn backoff_new() {
        let f = |retries, factor, min_duration, expected: &str| match Backoff::new(retries, factor, min_duration) {
            Ok(_) => assert_eq!(expected, ""),
            Err(e) => assert!(!expected.is_empty() && e.to_string().contains(expected), "{e}"),
        };
        // empty retries
        f(0, 1.1, 10 * MS, "retries must be greater than 0");
        // empty factor
        f(1, 0.0, 10 * MS, "factor must be greater than 1");
        // empty minDuration
        f(1, 1.1, 0, "minimum duration must be greater than 0");
        // no errors
        f(1, 1.1, 10 * MS, "");
    }
}
