//! What Linux needs to know about files.
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, IntoRawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use esm_runtime::metrics;
use memmap2::{Advice, Mmap};

pub(crate) use std::os::unix::fs::FileExt;

/// Fsyncs the file or directory at `path`.
pub(super) fn sync(path: &Path) -> io::Result<()> {
    let file = File::open(path)?;
    file.sync_all()?;
    close(file)
}

/// Closes `f` and returns the error, which dropping it would ignore.
pub(super) fn close(f: File) -> io::Result<()> {
    let fd = f.into_raw_fd();
    // SAFETY: `into_raw_fd` passed the ownership of the descriptor here.
    if unsafe { libc::close(fd) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Creates a symlink to the directory `target` at `link`.
pub(super) fn symlink_dir(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

pub(super) fn mkdir_all(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().recursive(true).mode(0o755).create(path)
}

fn statfs(path: &Path) -> io::Result<libc::statfs> {
    let path = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: statfs is a plain C struct, for which all zeroes is a valid value.
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is NUL-terminated and `st` is a valid out pointer.
    if unsafe { libc::statfs(path.as_ptr(), &raw mut st) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(st)
}

/// The total space of the file system at `path`, and the free space for unprivileged users.
pub(super) fn disk_space(path: &Path) -> io::Result<(u64, u64)> {
    let st = statfs(path)?;
    let block = st.f_bsize.unsigned_abs();
    Ok((st.f_blocks * block, st.f_bavail * block))
}

/// The name of the type of the file system at `path`.
pub(super) fn fs_type(path: &Path) -> &'static str {
    // The type of `f_type` differs between architectures.
    #[allow(clippy::unnecessary_cast)]
    statfs(path).map_or("unknown", |st| fs_type_name(st.f_type as i64))
}

/// Names by the magic numbers of `include/uapi/linux/magic.h`.
fn fs_type_name(magic: i64) -> &'static str {
    match magic {
        0xEF53 => "ext2/ext3/ext4",
        0xabba1974 => "xenfs",
        0x9123683E => "btrfs",
        0x3434 => "nilfs",
        0xF2F52010 => "f2fs",
        0xf995e849 => "hpfs",
        0x9660 => "isofs",
        0x72b6 => "jffs2",
        0x58465342 => "xfs",
        0x6165676C => "pstorefs",
        0xde5e81e4 => "efivarfs",
        0x00c0ffee => "hostfs",
        0x794c7630 => "overlayfs",
        0x65735546 => "fuse",
        0xca451a4e => "bcachefs",
        0xadf5 => "adfs",
        0xadff => "affs",
        0x5346414F => "afs",
        0x0187 => "autofs",
        0xf15f => "ecryptfs",
        0x414A53 => "efs",
        0xE0F5E1E2 => "erofs",
        0x6969 => "nfs",
        0xFF534D42 => "cifs",
        0x6c6f6f70 => "binderfs",
        0xBAD1DEA => "futexfs",
        _ => "unknown",
    }
}

fn max_map_count() -> std::io::Result<u64> {
    let data = std::fs::read_to_string("/proc/sys/vm/max_map_count")?;
    data.trim().parse().map_err(std::io::Error::other)
}

// mmap fails when vm_mmapped_files gets close to this.
inventory::submit! {
    metrics::Init(|| {
        metrics::register_gauge("vm_max_map_count", || {
            max_map_count().map_or_else(
                |e| {
                    esm_runtime::errorf!("cannot read /proc/sys/vm/max_map_count: {e}");
                    0.0
                },
                |n| n as f64,
            )
        });
    })
}

/// Whether removing a directory may succeed later. Some NFS implementations return EEXIST instead of ENOTEMPTY.
/// Stale file handles aren't temporary: they mean that the locking options are wrong.
pub(super) fn is_temporary_nfs_error(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::EEXIST | libc::ENOTEMPTY | libc::EBUSY))
}

/// How a file is going to be read.
#[derive(Clone, Copy, Debug)]
pub(super) enum Access {
    Random,
    Sequential,
    Prefetch,
}

/// Tells the kernel how `file` and its mapping `map` are going to be read.
pub(super) fn advise(file: &File, map: Option<&Mmap>, access: Access) -> io::Result<()> {
    let (fadvice, madvice) = match access {
        Access::Random => (libc::POSIX_FADV_RANDOM, Advice::Random),
        Access::Sequential => (libc::POSIX_FADV_SEQUENTIAL, Advice::Sequential),
        Access::Prefetch => (libc::POSIX_FADV_WILLNEED, Advice::WillNeed),
    };
    // SAFETY: the descriptor is owned by `file`.
    let code = unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, fadvice) };
    if code != 0 {
        return Err(io::Error::from_raw_os_error(code));
    }
    map.map_or(Ok(()), |map| map.advise(madvice))
}

/// Drops `len` bytes at `offset` from the page cache. A zero length means the rest of the file.
pub(crate) fn drop_from_page_cache(file: &File, offset: u64, len: u64) -> io::Result<()> {
    let (offset, len) = (offset as libc::off_t, len as libc::off_t);
    // SAFETY: the descriptor is owned by `file`.
    match unsafe { libc::posix_fadvise(file.as_raw_fd(), offset, len, libc::POSIX_FADV_DONTNEED) } {
        0 => Ok(()),
        code => Err(io::Error::from_raw_os_error(code)),
    }
}

/// The length to map for a file of `len` bytes: rounded up to 4KB as `man 2 mmap` recommends. It helps against
/// SIGBUS in over-reading copies.
pub(super) fn mmap_len(len: usize) -> usize {
    len.next_multiple_of(4096)
}

/// Whether [`is_page_resident`] works.
pub(super) const HAS_MINCORE: bool = true;

/// Whether the page of `map` at the page-aligned offset `off` is in memory.
pub(super) fn is_page_resident(map: &Mmap, off: usize) -> bool {
    let mut result = 0u8;
    let page = map[off..].as_ptr().cast_mut();
    // SAFETY: `page` is a page-aligned address inside the mapping, and one byte of `result` covers one page.
    if unsafe { libc::mincore(page.cast(), 1, &raw mut result) } != 0 {
        esm_runtime::panicf!("FATAL: cannot call mincore(ptr={page:p}, 1): {}", io::Error::last_os_error());
    }
    result & 1 == 1
}
