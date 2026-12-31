//! What Windows needs to know about files, see `fs_windows.go`.
use std::fs::File;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::IntoRawHandle;
use std::path::Path;

use memmap2::Mmap;
use windows_sys::Win32::Foundation::{CloseHandle, ERROR_DIR_NOT_EMPTY};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

/// Reads at an offset, as `std::os::unix::fs::FileExt` does.
pub(crate) trait FileExt {
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> io::Result<()>;
}

impl FileExt for File {
    fn read_exact_at(&self, mut buf: &mut [u8], mut offset: u64) -> io::Result<()> {
        while !buf.is_empty() {
            // It moves the cursor of the file, too, which nothing uses here.
            match std::os::windows::fs::FileExt::seek_read(self, buf, offset) {
                Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "failed to fill whole buffer")),
                Ok(n) => {
                    buf = &mut buf[n..];
                    offset += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

/// Flushes the file at `path` to the disk. Directories can't be synced.
pub(super) fn sync(path: &Path) -> io::Result<()> {
    if std::fs::metadata(path)?.is_dir() {
        return Ok(());
    }
    // `FlushFileBuffers` needs write access.
    let file = File::options().write(true).open(path)?;
    file.sync_all()?;
    close(file)
}

/// Closes `f` and returns the error, which dropping it would ignore.
pub(super) fn close(f: File) -> io::Result<()> {
    // SAFETY: `into_raw_handle` passes the ownership of the handle here.
    if unsafe { CloseHandle(f.into_raw_handle()) } != 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Creates a symlink to the directory `target` at `link`.
pub(super) fn symlink_dir(target: &Path, link: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_dir(target, link)
}

pub(super) fn mkdir_all(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

/// The total space of the file system at `path`, and the free space for the user of the process.
pub(super) fn disk_space(path: &Path) -> io::Result<(u64, u64)> {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let (mut free, mut total) = (0, 0);
    // SAFETY: `path` is NUL-terminated, and the out pointers are valid or null.
    let ok = unsafe { GetDiskFreeSpaceExW(path.as_ptr(), &raw mut free, &raw mut total, std::ptr::null_mut()) };
    if ok != 0 { Ok((total, free)) } else { Err(io::Error::last_os_error()) }
}

/// Go doesn't determine the type of the file system on Windows either.
pub(super) fn fs_type(_path: &Path) -> &'static str {
    "unknown"
}

/// Whether removing a directory may succeed later.
pub(super) fn is_temporary_nfs_error(e: &io::Error) -> bool {
    e.raw_os_error() == Some(ERROR_DIR_NOT_EMPTY as i32)
}

/// How a file is going to be read.
#[derive(Clone, Copy, Debug)]
pub(super) enum Access {
    Random,
    Sequential,
    Prefetch,
}

/// Does nothing, as in Go: there are no such hints for open files.
pub(super) fn advise(_file: &File, _map: Option<&Mmap>, _access: Access) -> io::Result<()> {
    Ok(())
}

/// Does nothing, as in Go: there is no such call. The system drops unused pages itself when it needs the memory.
pub(crate) fn drop_from_page_cache(_file: &File, _offset: u64, _len: u64) -> io::Result<()> {
    Ok(())
}

/// The length to map for a file of `len` bytes. Views can't be longer than the file.
pub(super) fn mmap_len(len: usize) -> usize {
    len
}

/// Whether [`is_page_resident`] works. As in Go, all the reads go through the mapping.
pub(super) const HAS_MINCORE: bool = false;

pub(super) fn is_page_resident(_map: &Mmap, _off: usize) -> bool {
    true
}
