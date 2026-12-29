//! Writing profiles in the format of pprof, see
//! <https://github.com/google/pprof/blob/main/proto/profile.proto>.
use std::collections::BTreeMap;
use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use flate2::Compression;
use flate2::write::GzEncoder;

use super::heap::Profile;

/// Memory allocated at one place.
#[derive(Debug, PartialEq)]
pub struct Sample {
    /// The return addresses, with the innermost function first.
    pub stack: Vec<u64>,
    pub objects: u64,
    pub bytes: u64,
}

/// Code of a file which is mapped into memory.
#[derive(Debug, PartialEq)]
pub struct Mapping {
    pub start: u64,
    pub limit: u64,
    /// The offset in the file.
    pub offset: u64,
    pub filename: String,
}

/// The functions of the allocator, which pprof leaves out of the stacks.
const ALLOCATOR_FRAMES: &str =
    r"_rjem_je_.*|(m|c|re|(d|s)?(m|r)?)allocx?|do_rallocx|posix_memalign|__rust_.*alloc.*|(<?alloc|hashbrown)::raw.*";

/// A message in the wire format of protobuf.
#[derive(Default)]
struct Message(Vec<u8>);

impl Message {
    fn varint(&mut self, mut v: u64) {
        while v >= 0x80 {
            self.0.push(v as u8 | 0x80);
            v >>= 7;
        }
        self.0.push(v as u8);
    }

    fn int(&mut self, field: u64, v: u64) {
        self.varint(field << 3);
        self.varint(v);
    }

    fn bytes(&mut self, field: u64, data: &[u8]) {
        self.varint(field << 3 | 2);
        self.varint(data.len() as u64);
        self.0.extend_from_slice(data);
    }

    fn packed(&mut self, field: u64, values: impl IntoIterator<Item = u64>) {
        let mut packed = Message::default();
        values.into_iter().for_each(|v| packed.varint(v));
        self.bytes(field, &packed.0);
    }
}

/// The string table. Its first entry must be empty.
struct Strings(Vec<String>);

impl Strings {
    fn index(&mut self, s: &str) -> u64 {
        let i = self.0.iter().position(|known| known == s).unwrap_or_else(|| {
            self.0.push(s.to_owned());
            self.0.len() - 1
        });
        i as u64
    }

    /// A `ValueType`.
    fn value_type(&mut self, name: &str, unit: &str) -> Vec<u8> {
        let mut m = Message::default();
        m.int(1, self.index(name));
        m.int(2, self.index(unit));
        m.0
    }
}

/// Encodes `p` as a gzipped `Profile` message with the value types of Go's heap profiles, except for those of all the
/// allocations, which jemalloc doesn't count. `function_at` returns the mangled name of the function at an address.
pub fn encode<'a>(p: &Profile, function_at: &dyn Fn(u64) -> Option<&'a str>) -> Result<Vec<u8>> {
    let mut strings = Strings(vec![String::new()]);
    let mut out = Message::default();
    out.bytes(1, &strings.value_type("inuse_objects", "count"));
    out.bytes(1, &strings.value_type("inuse_space", "bytes"));

    // The ids of the locations by address.
    let mut locations = BTreeMap::new();
    for sample in &p.samples {
        let ids = sample.stack.iter().map(|return_address| {
            // The call is before the address it returns to.
            let next_id = locations.len() as u64 + 1;
            *locations.entry(return_address.saturating_sub(1)).or_insert(next_id)
        });
        let mut m = Message::default();
        m.packed(1, ids);
        m.packed(2, [sample.objects, sample.bytes]);
        out.bytes(2, &m.0);
    }
    let mut functions = BTreeMap::new();
    for (&address, &id) in &locations {
        let mut m = Message::default();
        m.int(1, id);
        if let Some(i) = p.mappings.iter().position(|m| (m.start..m.limit).contains(&address)) {
            m.int(2, i as u64 + 1);
        }
        m.int(3, address);
        if let Some(name) = function_at(address) {
            let next_id = functions.len() as u64 + 1;
            let mut line = Message::default();
            line.int(1, *functions.entry(name).or_insert(next_id));
            m.bytes(4, &line.0);
        }
        out.bytes(4, &m.0);
    }
    let has_functions = !functions.is_empty();
    for (i, mapping) in p.mappings.iter().enumerate() {
        let mut m = Message::default();
        m.int(1, i as u64 + 1);
        m.int(2, mapping.start);
        m.int(3, mapping.limit);
        m.int(4, mapping.offset);
        m.int(5, strings.index(&mapping.filename));
        // With the names of the program there is nothing left which pprof should ask the server for.
        m.int(7, u64::from(has_functions));
        out.bytes(3, &m.0);
    }
    for (name, id) in functions {
        let mut m = Message::default();
        m.int(1, id);
        // pprof demangles names which are the same as the system name.
        m.int(2, strings.index(name));
        m.int(3, strings.index(name));
        out.bytes(5, &m.0);
    }
    out.int(7, strings.index(ALLOCATOR_FRAMES));
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    out.int(9, now.as_nanos() as u64);
    out.bytes(11, &strings.value_type("space", "bytes"));
    out.int(12, p.period);
    let comment = "Only memory allocated since the first request for a heap profile is seen.";
    out.int(13, strings.index(comment));
    out.int(14, strings.index("inuse_space"));
    for s in &strings.0 {
        out.bytes(6, s.as_bytes());
    }

    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(&out.0)?;
    Ok(gz.finish()?)
}
