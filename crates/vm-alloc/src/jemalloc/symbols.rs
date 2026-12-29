//! The names of the functions in an ELF file. `go tool pprof` finds only a part of them on its own, since it doesn't
//! understand all the debug info of Rust.
use std::fs::File;
use std::io;
use std::os::unix::fs::FileExt;
use std::path::Path;

const PT_LOAD: u32 = 1;
const SHT_SYMTAB: u32 = 2;
const STT_FUNC: u8 = 2;

/// Reads little-endian numbers at fixed offsets. Offsets outside of the data yield zeros.
struct Record<'a>(&'a [u8]);

impl Record<'_> {
    fn bytes<const N: usize>(&self, offset: usize) -> [u8; N] {
        self.0.get(offset..offset + N).and_then(|b| b.try_into().ok()).unwrap_or([0; N])
    }

    fn u16(&self, offset: usize) -> u16 {
        u16::from_le_bytes(self.bytes(offset))
    }

    fn u32(&self, offset: usize) -> u32 {
        u32::from_le_bytes(self.bytes(offset))
    }

    fn u64(&self, offset: usize) -> u64 {
        u64::from_le_bytes(self.bytes(offset))
    }
}

struct Function {
    address: u64,
    size: u64,
    /// The offset in `names`.
    name: usize,
}

/// A part of the file with its address.
struct Segment {
    offset: u64,
    address: u64,
    size: u64,
}

/// The functions of a file, sorted by address.
pub struct Symbols {
    functions: Vec<Function>,
    segments: Vec<Segment>,
    names: Vec<u8>,
}

fn read(file: &File, offset: u64, size: u64) -> io::Result<Vec<u8>> {
    if offset.checked_add(size).is_none_or(|end| file.metadata().is_ok_and(|m| end > m.len())) {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let mut data = vec![0; size as usize];
    file.read_exact_at(&mut data, offset)?;
    Ok(data)
}

impl Symbols {
    /// Reads the symbol table of a 64-bit little-endian file. It is empty if the file was stripped.
    pub fn read(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let header = read(&file, 0, 64)?;
        if !header.starts_with(b"\x7fELF\x02\x01") {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "not a 64-bit ELF file"));
        }
        let header = Record(&header);
        let table = |offset: usize, entry_size: usize, count: usize| {
            let (entry_size, count) = (header.u16(entry_size), header.u16(count));
            let data = read(&file, header.u64(offset), u64::from(entry_size) * u64::from(count))?;
            Ok::<_, io::Error>((data, usize::from(entry_size).max(1)))
        };
        let (segments, segment_size) = table(0x20, 0x36, 0x38)?;
        let segments = segments.chunks(segment_size).map(Record).filter(|p| p.u32(0) == PT_LOAD);
        let segments =
            segments.map(|p| Segment { offset: p.u64(8), address: p.u64(0x10), size: p.u64(0x20) }).collect();

        let (sections, section_size) = table(0x28, 0x3a, 0x3c)?;
        let sections: Vec<_> = sections.chunks(section_size).map(Record).collect();
        let content = |section: &Record| read(&file, section.u64(0x18), section.u64(0x20));
        let mut symbols = Symbols { functions: Vec::new(), segments, names: Vec::new() };
        if let Some(table) = sections.iter().find(|s| s.u32(4) == SHT_SYMTAB)
            && let Some(names) = sections.get(table.u32(0x28) as usize)
        {
            symbols.names = content(names)?;
            let entries = content(table)?;
            let entries = entries.chunks(24).map(Record).filter(|e| e.bytes::<1>(4)[0] & 0xf == STT_FUNC);
            symbols.functions =
                entries.map(|e| Function { address: e.u64(8), size: e.u64(16), name: e.u32(0) as usize }).collect();
            symbols.functions.sort_by_key(|f| f.address);
        }
        Ok(symbols)
    }

    /// The name of the function with the code at `offset` in the file, as the compiler has mangled it.
    pub fn function_at(&self, offset: u64) -> Option<&str> {
        let segment = self.segments.iter().find(|s| offset.checked_sub(s.offset).is_some_and(|n| n < s.size))?;
        let address = segment.address + (offset - segment.offset);
        let next = self.functions.partition_point(|f| f.address <= address);
        let function = &self.functions[..next].last().filter(|f| address - f.address < f.size)?;
        let name = self.names.get(function.name..)?;
        std::str::from_utf8(name.split(|&b| b == 0).next()?).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[unsafe(no_mangle)]
    #[inline(never)]
    extern "C" fn vm_alloc_test_function(x: u64) -> u64 {
        std::hint::black_box(x) + 1
    }

    #[test]
    fn finds_functions_of_this_program() {
        let address = vm_alloc_test_function as *const () as u64;
        let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
        let mapping =
            maps.lines().filter_map(super::super::heap::parse_mapping).find(|m| (m.start..m.limit).contains(&address));
        let mapping = mapping.unwrap();
        let symbols = Symbols::read(Path::new("/proc/self/exe")).unwrap();
        assert_eq!(symbols.function_at(address - mapping.start + mapping.offset), Some("vm_alloc_test_function"));
        assert_eq!(symbols.function_at(u64::MAX), None);
    }

    #[test]
    fn rejects_other_files() {
        assert!(Symbols::read(Path::new("/proc/self/maps")).is_err());
        assert!(Symbols::read(Path::new("/nonexistent")).is_err());
    }
}
