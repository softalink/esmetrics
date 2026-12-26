//! `lib/prompb`: the Prometheus remote write messages.
use std::borrow::Cow;

/// A timeseries label. Values are bytes: they need not be valid UTF-8.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Label<'a> {
    pub name: Cow<'a, [u8]>,
    pub value: Cow<'a, [u8]>,
}

impl<'a> Label<'a> {
    /// A label borrowing `name` and `value`.
    pub fn new(name: &'a (impl AsRef<[u8]> + ?Sized), value: &'a (impl AsRef<[u8]> + ?Sized)) -> Self {
        Self { name: Cow::Borrowed(name.as_ref()), value: Cow::Borrowed(value.as_ref()) }
    }

    /// A label owning its bytes.
    pub fn owned(name: impl Into<Vec<u8>>, value: impl Into<Vec<u8>>) -> Label<'static> {
        Label { name: Cow::Owned(name.into()), value: Cow::Owned(value.into()) }
    }
}
