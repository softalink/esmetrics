//! Strings which came off the wire. Go keeps their bytes, while most callers want `&str`.

#[derive(Clone, Debug)]
pub(crate) enum Text {
    Utf8(String),
    /// The bytes and their lossy form.
    Other(Box<(Vec<u8>, String)>),
}

impl Text {
    pub fn from_bytes(bytes: Vec<u8>) -> Text {
        match String::from_utf8(bytes) {
            Ok(s) => Text::Utf8(s),
            Err(e) => {
                let lossy = String::from_utf8_lossy(e.as_bytes()).into_owned();
                Text::Other(Box::new((e.into_bytes(), lossy)))
            }
        }
    }

    /// Invalid UTF-8 is replaced with U+FFFD.
    pub fn as_str(&self) -> &str {
        match self {
            Text::Utf8(s) => s,
            Text::Other(b) => &b.1,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        match self {
            Text::Utf8(s) => s.as_bytes(),
            Text::Other(b) => &b.0,
        }
    }
}

impl PartialEq for Text {
    fn eq(&self, other: &Text) -> bool {
        self.as_bytes() == other.as_bytes()
    }
}
