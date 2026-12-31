//! What the handlers read from a request besides its body.
use anyhow::Result;
use esm_http::httpserver::Request;
use esm_protocol::prompb::Label;
use esm_protocol::protoparser::protoparserutil::{get_extra_labels, parse_request_uri};

/// The `extra_label` query args and the Pushgateway-style labels of the path.
pub(crate) fn extra_labels(req: &Request) -> Result<Vec<Label<'static>>> {
    let (_, args) = parse_request_uri(&req.request_uri);
    get_extra_labels(&req.url.path, &args)
}

pub(crate) fn content_encoding(req: &Request) -> String {
    req.header("Content-Encoding").to_owned()
}
