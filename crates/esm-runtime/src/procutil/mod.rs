//! `lib/procutil`: signals. Also the process limits, which the Go runtime handles on its own.
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

pub const SIGHUP: i32 = 1;
pub const SIGINT: i32 = 2;
pub const SIGTERM: i32 = 15;

#[cfg(test)]
mod tests {
    use std::time::Duration;

    #[test]
    fn receives_sighup() {
        let rx = super::new_sighup_chan();
        super::self_sighup();
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(super::SIGHUP));
    }
}
