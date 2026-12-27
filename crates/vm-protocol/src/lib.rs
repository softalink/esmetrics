//! Ingestion protocols, prompb and relabeling.
mod arena;
pub mod fastfloat;
mod fastjson;
mod gojson;
pub mod goyaml;
pub mod influxutil;
pub mod ingestserver;
pub mod prommetadata;
pub mod prompb;
pub mod promrelabel;
pub mod promutil;
mod protobuf;
pub mod protoparser;
pub use vm_util::writeconcurrencylimiter;

/// Go's `%q` for a byte string that may not be valid UTF-8.
pub fn quote_bytes(s: &[u8]) -> String {
    let mut out = String::from("\"");
    for chunk in s.utf8_chunks() {
        let q = format!("{}", vm_runtime::gofmt::Quoted(chunk.valid()));
        out.push_str(&q[1..q.len() - 1]);
        for b in chunk.invalid() {
            out.push_str(&format!("\\x{b:02x}"));
        }
    }
    out.push('"');
    out
}
