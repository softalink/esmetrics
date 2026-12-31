//! JSON encoding of array and map attribute values, as fastjson marshals them.
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine;
use esm_runtime::gofmt;

use super::{bytes, fields, find_bytes, format_float, get};
use crate::promutil::json_string;

/// Bounds the recursion over nested values.
const MAX_DEPTH: usize = 100;

fn string(b: &[u8]) -> String {
    json_string(&String::from_utf8_lossy(b)).replace("\\u003c", "<").replace("\\u003e", ">").replace("\\u0026", "&")
}

pub(super) fn array_value(src: &[u8], depth: usize) -> Result<String> {
    if depth > MAX_DEPTH {
        bail!("too deeply nested attribute value");
    }
    let mut items = Vec::new();
    fields(src, |f| {
        if f.num == 1 {
            let data = bytes(&f, "Value data")?;
            items.push(any_value(data, depth + 1).context("cannot decode AnyValue")?);
        }
        Ok(())
    })?;
    Ok(format!("[{}]", items.join(",")))
}

/// The JSON of the first set field of an `AnyValue`.
fn any_value(src: &[u8], depth: usize) -> Result<String> {
    let mut rest = src;
    while !rest.is_empty() {
        let f = crate::protobuf::next_field(&mut rest).context("cannot read the next field")?;
        return Ok(match f.num {
            1 => string(bytes(&f, "StringValue")?),
            2 => get(f.bool_(), "BoolValue")?.to_string(),
            3 => get(f.int64(), "IntValue")?.to_string(),
            4 => {
                let v = get(f.double(), "DoubleValue")?;
                if v.is_finite() { gofmt::format_g(v) } else { json_string(&format_float(v)) }
            }
            5 => array_value(bytes(&f, "ArrayValue")?, depth).context("cannot decode ArrayValue")?,
            6 => key_value_list(bytes(&f, "KeyValueList")?, depth).context("cannot decode KeyValueList")?,
            7 => string(base64::engine::general_purpose::STANDARD.encode(bytes(&f, "BytesValue")?).as_bytes()),
            _ => continue,
        });
    }
    Ok("null".to_owned())
}

fn key_value_list(src: &[u8], depth: usize) -> Result<String> {
    if depth > MAX_DEPTH {
        return Err(anyhow!("too deeply nested attribute value"));
    }
    let mut members: Vec<(&[u8], String)> = Vec::new();
    fields(src, |f| {
        if f.num != 1 {
            return Ok(());
        }
        let data = bytes(&f, "Value data")?;
        let Some(key) = find_bytes(data, 1, "Key in KeyValue")? else {
            return Ok(());
        };
        let Some(value) = find_bytes(data, 2, "Value in KeyValue")? else {
            return Ok(());
        };
        let value = any_value(value, depth + 1).context("cannot decode AnyValue")?;
        match members.iter_mut().find(|(k, _)| *k == key) {
            Some(m) => m.1 = value,
            None => members.push((key, value)),
        }
        Ok(())
    })?;
    let items: Vec<String> = members.iter().map(|(k, v)| format!("{}:{v}", string(k))).collect();
    Ok(format!("{{{}}}", items.join(",")))
}
