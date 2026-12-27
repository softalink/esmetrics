//! HTTP headers stored in one buffer, so that adding one doesn't allocate.

/// An ordered multimap of header names to values. Names compare case-insensitively.
#[derive(Clone, Default)]
pub struct Headers {
    buf: String,
    /// `(start, name end, value end)` offsets into `buf`.
    entries: Vec<(u32, u32, u32)>,
    /// The values which aren't UTF-8, by their offset in `buf`, which holds their lossy form.
    raw: Vec<(u32, Box<[u8]>)>,
}

impl Headers {
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a header, keeping the existing ones with the same name.
    pub fn add(&mut self, name: &str, value: &str) {
        let start = self.buf.len() as u32;
        self.buf.push_str(name);
        let name_end = self.buf.len() as u32;
        self.buf.push_str(value);
        self.entries.push((start, name_end, self.buf.len() as u32));
    }

    /// [`add`](Self::add) for a value received as bytes.
    pub fn add_bytes(&mut self, name: &str, value: &[u8]) {
        match std::str::from_utf8(value) {
            Ok(value) => self.add(name, value),
            Err(_) => {
                self.add(name, &String::from_utf8_lossy(value));
                if let Some(&(_, name_end, _)) = self.entries.last() {
                    self.raw.push((name_end, value.into()));
                }
            }
        }
    }

    /// The bytes of the first value of `name`, or `b""`. Other methods show invalid UTF-8 as U+FFFD.
    pub fn value_bytes(&self, name: &str) -> &[u8] {
        let named = |&&(s, n, _): &&(u32, u32, u32)| self.buf[s as usize..n as usize].eq_ignore_ascii_case(name);
        let Some(&(_, n, v)) = self.entries.iter().find(named) else { return b"" };
        let raw = self.raw.iter().find(|(start, _)| *start == n);
        raw.map_or(&self.buf.as_bytes()[n as usize..v as usize], |(_, value)| value)
    }

    /// Replaces all the values of `name`.
    pub fn set(&mut self, name: &str, value: &str) {
        self.remove(name);
        self.add(name, value);
    }

    pub fn remove(&mut self, name: &str) {
        let buf = &self.buf;
        self.entries.retain(|&(s, n, _)| !buf[s as usize..n as usize].eq_ignore_ascii_case(name));
    }

    /// The first value of `name`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v)
    }

    /// The first value of `name`, or `""` like Go's `Header.Get`.
    pub fn value(&self, name: &str) -> &str {
        self.get(name).unwrap_or("")
    }

    pub fn values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.iter().filter(move |(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Whether a comma-separated header such as `Connection` lists `token`.
    pub fn has_token(&self, name: &str, token: &str) -> bool {
        self.values(name).any(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case(token)))
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries.iter().map(|&(s, n, v)| (&self.buf[s as usize..n as usize], &self.buf[n as usize..v as usize]))
    }

    /// [`iter`](Self::iter) without replacing invalid UTF-8.
    pub fn iter_bytes(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.entries.iter().map(|&(s, n, v)| {
            let raw = self.raw.iter().find(|(start, _)| *start == n);
            let value = raw.map_or(&self.buf.as_bytes()[n as usize..v as usize], |(_, value)| value);
            (&self.buf[s as usize..n as usize], value)
        })
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn clear(&mut self) {
        self.buf.clear();
        self.entries.clear();
        self.raw.clear();
    }

    /// Drops buffers which a previous large request has grown.
    pub(crate) fn shrink(&mut self, max_bytes: usize) {
        if self.buf.capacity() > max_bytes {
            self.buf = String::new();
            self.entries = Vec::new();
            self.raw = Vec::new();
        }
    }
}

impl std::fmt::Debug for Headers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// Go's `http.CanonicalHeaderKey`: `content-type` -> `Content-Type`.
pub fn canonical_header_key(name: &str) -> String {
    let is_token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    if !name.bytes().all(is_token) {
        return name.to_owned();
    }
    let mut upper = true;
    name.chars()
        .map(|c| {
            let c2 = if upper { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() };
            upper = c == '-';
            c2
        })
        .collect()
}
