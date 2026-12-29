//! Where `time` finds time zones (`zoneinfo_read.go` and `initLocal` of `zoneinfo_unix.go`).
//!
//! As in Go with `time/tzdata` imported, the zone database is embedded in the binary, so zone
//! names work on hosts and in images without one.

use std::io;

use anyhow::{Result, anyhow, bail};

use super::Location;

/// `lib/time/zoneinfo.zip` of the Go 1.27.5 toolchain (tzdata 2026c, public domain), which
/// holds the same bytes as the string embedded by its `time/tzdata` package.
static EMBEDDED: &[u8] = include_bytes!("zoneinfo.zip");

/// The zone directories of the system.
#[cfg(windows)]
const PLATFORM_SOURCES: [&str; 0] = [];
#[cfg(unix)]
const PLATFORM_SOURCES: [&str; 4] =
    ["/usr/share/zoneinfo/", "/usr/share/lib/zoneinfo/", "/usr/lib/locale/TZ/", "/etc/zoneinfo"];

/// The larger files aren't zone files.
const MAX_FILE_SIZE: u64 = 10 << 20;

/// Why a source didn't give the zone. `None` means it doesn't have it.
type LoadError = Option<String>;

/// `time.LoadLocation(name)`
pub(super) fn load(name: &str) -> Result<Location> {
    if name.is_empty() || name == "UTC" {
        return Ok(Location::utc());
    }
    if name == "Local" {
        return Ok(local());
    }
    if name.contains("..") || name.starts_with('/') || name.starts_with('\\') {
        bail!("time: invalid location name");
    }
    let mut first_err = None;
    if let Some(dir) = std::env::var_os("ZONEINFO").filter(|dir| !dir.is_empty()) {
        match load_from(&dir.to_string_lossy(), name) {
            Ok(location) => return Ok(location),
            Err(err) => first_err = err,
        }
    }
    load_location(name, &PLATFORM_SOURCES)
        .map_err(|err| anyhow!(first_err.or(err).unwrap_or_else(|| format!("unknown time zone {name}"))))
}

/// The zone of the system. As in Go, `TZ` isn't used.
#[cfg(windows)]
fn local() -> Location {
    super::windows::local().map_or_else(Location::utc, |zone| zone.location)
}

/// The zone of `TZ`, or the one of the system without `TZ`. Falls back to UTC.
#[cfg(unix)]
fn local() -> Location {
    let loaded = match std::env::var_os("TZ") {
        None => load_location("localtime", &["/etc"]).ok(),
        Some(tz) => {
            let tz = tz.to_string_lossy();
            let tz = tz.strip_prefix(':').unwrap_or(&tz);
            if tz.starts_with('/') {
                load_location(tz, &[""]).ok()
            } else if !tz.is_empty() && tz != "UTC" {
                load_location(tz, &PLATFORM_SOURCES).ok()
            } else {
                None
            }
        }
    };
    loaded.unwrap_or_else(Location::utc)
}

/// Loads the zone from the first of the `sources` having it, or from the embedded database.
fn load_location(name: &str, sources: &[&str]) -> Result<Location, LoadError> {
    let mut first_err = None;
    for source in sources {
        match load_from(source, name) {
            Ok(location) => return Ok(location),
            Err(err) => first_err = first_err.or(err),
        }
    }
    from_zip(EMBEDDED, name).and_then(parse).map_err(|err| first_err.or(err))
}

/// Loads the zone from a directory or an uncompressed zip file. An empty `source` means that
/// `name` is the path of the zone file.
fn load_from(source: &str, name: &str) -> Result<Location, LoadError> {
    if source.len() > 4 && source.ends_with(".zip") {
        let zip = read_file(source)?;
        return from_zip(&zip, name).and_then(parse);
    }
    let data = if source.is_empty() { read_file(name) } else { read_file(&format!("{source}/{name}")) };
    parse(&data?)
}

fn parse(data: &[u8]) -> Result<Location, LoadError> {
    Location::parse(data).ok_or_else(|| Some("malformed time zone information".to_owned()))
}

fn read_file(path: &str) -> Result<Vec<u8>, LoadError> {
    let read = || -> io::Result<Vec<u8>> {
        let mut data = Vec::new();
        io::Read::read_to_end(&mut io::Read::take(std::fs::File::open(path)?, MAX_FILE_SIZE + 1), &mut data)?;
        Ok(data)
    };
    match read() {
        Ok(data) if data.len() as u64 > MAX_FILE_SIZE => Err(Some(format!("time: file {path} is too large"))),
        Ok(data) => Ok(data),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Err(None),
        Err(err) => Err(Some(errno_text(&err))),
    }
}

/// The text of Go's `syscall.Errno`, such as `is a directory`.
fn errno_text(err: &io::Error) -> String {
    let mut text = err.to_string();
    if let Some(n) = text.find(" (os error ") {
        text.truncate(n);
    }
    if let Some(first) = text.get_mut(..1) {
        first.make_ascii_lowercase();
    }
    text
}

/// Returns the file `name` of an uncompressed zip file.
fn from_zip<'a>(zip: &'a [u8], name: &str) -> Result<&'a [u8], LoadError> {
    let corrupt = || Some("corrupt zip file".to_owned());
    // Little-endian fields of 2 and 4 bytes.
    let get = |at: usize, width: usize| -> Result<usize, LoadError> {
        let bytes = zip.get(at..at + width).ok_or_else(corrupt)?;
        Ok(bytes.iter().rev().fold(0, |n, &b| n << 8 | usize::from(b)))
    };
    let tail = zip.len().checked_sub(22).ok_or_else(corrupt)?;
    if get(tail, 4)? != 0x0605_4b50 {
        return Err(corrupt());
    }
    let mut entry = get(tail + 16, 4)?;
    for _ in 0..get(tail + 10, 2)? {
        if get(entry, 4)? != 0x0201_4b50 {
            break;
        }
        let name_len = get(entry + 28, 2)?;
        if zip.get(entry + 46..entry + 46 + name_len).ok_or_else(corrupt)? == name.as_bytes() {
            if get(entry + 10, 2)? != 0 {
                return Err(Some(format!("unsupported compression for {name}")));
            }
            let (size, header) = (get(entry + 24, 4)?, get(entry + 42, 4)?);
            // The local header has its own lengths of the name and of the extra field.
            if get(header, 4)? != 0x0403_4b50 {
                return Err(corrupt());
            }
            let start = header + 30 + get(header + 26, 2)? + get(header + 28, 2)?;
            return zip.get(start..start + size).ok_or_else(corrupt);
        }
        entry += 46 + name_len + get(entry + 30, 2)? + get(entry + 32, 2)?;
    }
    Err(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_zones_load() {
        for name in ["UTC", "Europe/Kiev", "America/Argentina/Buenos_Aires", "Zulu", "Africa/Abidjan"] {
            let data = from_zip(EMBEDDED, name).unwrap();
            assert!(Location::parse(data).is_some(), "{name}");
        }
        assert_eq!(from_zip(EMBEDDED, "Europe"), Err(None));
        assert_eq!(from_zip(EMBEDDED, "Nope/Zone"), Err(None));
    }
}
