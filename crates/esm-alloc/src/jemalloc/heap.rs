//! Taking heap profiles with jemalloc.
use std::ffi::{CStr, CString, c_void};
use std::fs::File;
use std::io::{self, Read, Seek};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::Path;
use std::ptr;

use anyhow::{Context, Result, bail, ensure};
use tikv_jemalloc_sys::mallctl;

use super::pprof::{self, Mapping, Sample};
use super::symbols::Symbols;

/// Sets the option `name`, and returns its previous value.
fn swap_bool(name: &CStr, mut value: bool) -> io::Result<bool> {
    let mut old = false;
    let mut old_len = size_of::<bool>();
    // SAFETY: both pointers are valid for a `bool`, which is the type of the options used here, and `old_len` is its size.
    let err = unsafe {
        mallctl(name.as_ptr(), (&raw mut old).cast(), &mut old_len, (&raw mut value).cast(), size_of::<bool>())
    };
    if err == 0 { Ok(old) } else { Err(io::Error::from_raw_os_error(err)) }
}

/// Writes the profile to `path`.
fn dump(path: &CStr) -> io::Result<()> {
    let mut path = path.as_ptr();
    // SAFETY: `prof.dump` takes a pointer to a C string, which outlives the call.
    let err = unsafe {
        let new: *mut c_void = (&raw mut path).cast();
        mallctl(c"prof.dump".as_ptr(), ptr::null_mut(), ptr::null_mut(), new, size_of_val(&path))
    };
    if err == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(err)) }
}

/// Returns a sampled profile of the memory in use, in the gzipped format of pprof.
///
/// The first call starts the sampling, which costs nothing before. So only memory allocated since then is seen.
/// `wait` is called between the start of the sampling and the profile.
pub fn heap_profile(wait: &dyn Fn()) -> Result<Vec<u8>> {
    swap_bool(c"prof.active", true).context("heap profiling is disabled by MALLOC_CONF")?;
    wait();
    // SAFETY: the name is a C string.
    let fd = unsafe { libc::memfd_create(c"heap-profile".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error()).context("cannot create a file in memory");
    }
    // SAFETY: `fd` was opened above, and nothing else owns it.
    let mut file = unsafe { File::from_raw_fd(fd) };
    let path = CString::new(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
    dump(&path).context("cannot write the heap profile")?;
    let mut text = Vec::new();
    file.rewind()?;
    file.read_to_end(&mut text)?;
    // Paths of mapped files may hold any bytes.
    let text = String::from_utf8_lossy(&text);
    let exe = std::fs::read_link("/proc/self/exe").unwrap_or_default();
    let profile = parse(&text, &exe.to_string_lossy())?;
    // Without the names the profile is still usable together with the binary.
    let symbols = Symbols::read(Path::new("/proc/self/exe")).ok();
    let function_at = |address| {
        // The first mapping is the one of the program.
        let program = profile.mappings.first().filter(|m| (m.start..m.limit).contains(&address))?;
        symbols.as_ref()?.function_at(address - program.start + program.offset)
    };
    pprof::encode(&profile, &function_at)
}

/// What a profile of jemalloc says.
#[derive(Debug, Default, PartialEq)]
pub struct Profile {
    /// The average number of allocated bytes between samples.
    pub period: u64,
    pub samples: Vec<Sample>,
    /// The executable mappings, with the one of the program first, as pprof expects.
    pub mappings: Vec<Mapping>,
}

/// Parses the format `heap_v2` of jemalloc.
fn parse(text: &str, exe: &str) -> Result<Profile> {
    let (stacks, maps) = text.split_once("\nMAPPED_LIBRARIES:\n").context("the heap profile has no mappings")?;
    let mut lines = stacks.lines();
    let period = lines.next().and_then(|l| l.strip_prefix("heap_v2/")).and_then(|n| n.parse().ok());
    let period: u64 = period.context("unexpected format of the heap profile")?;
    ensure!(period > 0, "the sampling period of the heap profile is zero");
    let mut profile = Profile { period, ..Profile::default() };
    let mut stack = None;
    for line in lines {
        if let Some(addresses) = line.strip_prefix('@') {
            let parse = |a: &str| u64::from_str_radix(a.trim_start_matches("0x"), 16);
            stack = Some(addresses.split_whitespace().map(parse).collect::<Result<Vec<_>, _>>()?);
        } else if let Some(counts) = line.trim_start().strip_prefix("t*:")
            && let Some(stack) = stack.take()
        {
            let Some((objects, bytes)) = parse_counts(counts) else {
                bail!("bad counts in the heap profile: {line:?}")
            };
            if objects > 0 {
                let (objects, bytes) = unsample(objects, bytes, period);
                profile.samples.push(Sample { stack, objects, bytes });
            }
        }
        // The other lines are the counts per thread, and the totals before the first stack.
    }
    profile.mappings = maps.lines().filter_map(parse_mapping).collect();
    profile.mappings.sort_by_key(|m| m.filename != exe);
    Ok(profile)
}

/// Parses ` 13: 6688 [0: 0]`. The numbers in brackets are always zero without `prof_accum`.
fn parse_counts(s: &str) -> Option<(u64, u64)> {
    let (objects, rest) = s.trim_start().split_once(": ")?;
    let bytes = rest.split_whitespace().next()?;
    Some((objects.parse().ok()?, bytes.parse().ok()?))
}

/// Estimates the real numbers from the sampled ones, as `jeprof` does; the dump is made for this formula.
fn unsample(objects: u64, bytes: u64, period: u64) -> (u64, u64) {
    let size = bytes as f64 / objects as f64;
    let scale = 1.0 / (1.0 - (-size / period as f64).exp());
    ((objects as f64 * scale).round() as u64, (bytes as f64 * scale).round() as u64)
}

/// Parses a line of `/proc/self/maps`; `None` if the mapping has no code of a file.
pub fn parse_mapping(line: &str) -> Option<Mapping> {
    let mut rest = line;
    let mut next = || {
        let (field, tail) = rest.split_once(' ')?;
        rest = tail.trim_start();
        Some(field)
    };
    let (range, flags, offset, _device, _inode) = (next()?, next()?, next()?, next()?, next()?);
    let (start, limit) = range.split_once('-')?;
    let hex = |s| u64::from_str_radix(s, 16).ok();
    let is_file = rest.starts_with('/');
    (flags.contains('x') && is_file).then_some(())?;
    Some(Mapping { start: hex(start)?, limit: hex(limit)?, offset: hex(offset)?, filename: rest.to_owned() })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = "heap_v2/524288
  t*: 3: 1049600 [0: 0]
  t0: 3: 1049600 [0: 0]
@ 0x5000 0x5010 0x7001
  t*: 2: 1048576 [0: 0]
  t0: 1: 524288 [0: 0]
  t7: 1: 524288 [0: 0]
@ 0x5020
  t*: 1: 1024 [0: 0]
  t0: 1: 1024 [0: 0]
@ 0x5030
  t*: 0: 0 [0: 0]

MAPPED_LIBRARIES:
4000-5000 r--p 00000000 fd:00 11 /bin/program
7000-8000 r-xp 00001000 fd:00 12                         /lib/a library.so
5000-6000 r-xp 00000800 fd:00 11 /bin/program
9000-a000 rw-p 00000000 00:00 0
a000-b000 r-xp 00000000 00:00 0 [vdso]
";

    #[test]
    fn parses_dumps() {
        let p = parse(DUMP, "/bin/program").unwrap();
        assert_eq!(p.period, 524288);
        // The size of a sampled object of 512 KiB is taken with the probability 1-1/e.
        let large = Sample { stack: vec![0x5000, 0x5010, 0x7001], objects: 3, bytes: 1658823 };
        assert_eq!(p.samples, [large, Sample { stack: vec![0x5020], objects: 513, bytes: 524800 }]);
        let mapping =
            |start, limit, offset, filename: &str| Mapping { start, limit, offset, filename: filename.into() };
        let (program, library) =
            (mapping(0x5000, 0x6000, 0x800, "/bin/program"), mapping(0x7000, 0x8000, 0x1000, "/lib/a library.so"));
        assert_eq!(p.mappings, [program, library]);
    }

    #[test]
    fn rejects_other_formats() {
        for text in ["", "heap_v2/524288\n", "heap profile: 1: 2 [3: 4] @\n\nMAPPED_LIBRARIES:\n"] {
            assert!(parse(text, "").is_err(), "{text:?}");
        }
    }
}
