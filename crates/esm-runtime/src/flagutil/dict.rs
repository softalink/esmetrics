//! `flagutil.DictInt` and `flagutil.ParseJSONMap`.
use std::collections::BTreeMap;

use super::FlagValue;
use super::array::ArrayString;

/// A dictionary of named ints in the form `name1:value1,...,nameN:valueN`.
#[derive(Clone, Debug, Default)]
pub struct DictInt {
    default_value: i64,
    kvs: Vec<(String, i64)>,
}

impl DictInt {
    pub fn new(default_value: i64) -> Self {
        Self { default_value, kvs: Vec::new() }
    }

    /// The value for `key`, or the default.
    pub fn get(&self, key: &str) -> i64 {
        self.kvs.iter().find(|(k, _)| k == key).map_or(self.default_value, |(_, v)| *v)
    }
}

fn atoi(s: &str) -> Result<i64, String> {
    s.parse().map_err(|_| format!("strconv.Atoi: parsing {s:?}: invalid syntax"))
}

impl FlagValue for DictInt {
    fn parse(s: &str) -> Result<Self, String> {
        let mut d = Self::default();
        d.set(s)?;
        Ok(d)
    }

    fn set(&mut self, s: &str) -> Result<(), String> {
        let values = ArrayString::parse(s)?;
        if self.kvs.is_empty() && values.len() == 1 && !values[0].contains(':') {
            let v = atoi(&values[0])?;
            self.kvs.push((String::new(), v));
            self.default_value = v;
            return Ok(());
        }
        for x in values.iter() {
            let (k, v) = x.split_once(':').ok_or_else(|| format!("missing ':' in {x:?}"))?;
            let v = atoi(v).map_err(|e| format!("cannot parse value for key={k:?}: {e}"))?;
            if self.kvs.iter().any(|(key, _)| key == k) {
                return Err(format!("duplicate value for key={k:?}: {v}"));
            }
            self.kvs.push((k.to_owned(), v));
        }
        Ok(())
    }

    fn to_flag_string(&self) -> String {
        // The short form is a single int value.
        if let [(k, v)] = self.kvs.as_slice()
            && k.is_empty()
        {
            return v.to_string();
        }
        self.kvs.iter().map(|(k, v)| format!("{k}:{v}")).collect::<Vec<_>>().join(",")
    }

    fn usage_suffix(_: &str, default: &Self, _: &str) -> String {
        format!(
            " (default {})\nSupports an `array` of `key:value` entries separated by comma or specified via multiple flags.",
            default.default_value
        )
    }
}

/// Parses a JSON object with string values. An empty string or `null` gives `None`.
pub fn parse_json_map(s: &str) -> Result<Option<BTreeMap<String, String>>, serde_json::Error> {
    if s.is_empty() {
        return Ok(None);
    }
    serde_json::from_str(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_json_map_success() {
        for s in ["", "{}", r#"{"foo":"bar"}"#, r#"{"a":"b","c":"d"}"#] {
            let m = parse_json_map(s).unwrap();
            if s.is_empty() && m.is_none() {
                continue;
            }
            assert_eq!(serde_json::to_string(&m).unwrap(), s);
        }
    }

    #[test]
    fn parse_json_map_failure() {
        for s in ["foo", "123", "{", "{foo:bar}", r#"{"foo":1}"#, "[]", r#"{"foo":"bar","a":[123]}"#] {
            assert!(parse_json_map(s).is_err(), "expecting non-nil error for {s:?}");
        }
    }

    #[test]
    fn dict_int_set_success() {
        for s in ["123", "-234", "foo:123", "foo:123,bar:-42,baz:0,aa:43"] {
            assert_eq!(DictInt::parse(s).unwrap().to_flag_string(), s);
        }
    }

    #[test]
    fn dict_int_failure() {
        // Missing values, non-integer values and duplicate keys.
        for s in ["foo", "foo:", "foo:bar", "12.34", "foo:123.34", "a:234,k:123,k:432"] {
            assert!(DictInt::parse(s).is_err(), "expecting non-nil error for {s:?}");
        }
    }

    #[test]
    fn dict_int_get() {
        for (s, key, default_value, want) in
            [("foo:42", "", 123, 123), ("foo:42", "foo", 123, 42), ("532", "", 123, 532), ("532", "foo", 123, 532)]
        {
            let mut d = DictInt::new(default_value);
            d.set(s).unwrap();
            assert_eq!(d.get(key), want, "{s:?} {key:?}");
        }
    }
}
