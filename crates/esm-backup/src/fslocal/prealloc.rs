//! Preallocation of disk space.
use anyhow::Result;

pub(super) const CAN_PREALLOCATE: bool = cfg!(target_os = "linux");

#[cfg(target_os = "linux")]
pub(super) fn preallocate_file(path: &str, size: u64) -> Result<()> {
    use std::os::fd::AsRawFd;

    use anyhow::Context;

    if size == 0 {
        return Ok(());
    }
    let f = super::open_for_write(path).with_context(|| format!("cannot open {path:?} for preallocation"))?;
    let what = || format!("cannot fallocate {size} bytes for {path:?}");
    let len = libc::off64_t::try_from(size).with_context(what)?;
    loop {
        // SAFETY: a plain syscall for an open descriptor.
        if unsafe { libc::fallocate64(f.as_raw_fd(), 0, 0, len) } == 0 {
            return Ok(());
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e).with_context(what);
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub(super) fn preallocate_file(_: &str, _: u64) -> Result<()> {
    Ok(())
}
