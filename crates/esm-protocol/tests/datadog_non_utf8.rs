//! Protobuf strings keep their bytes, as Go's do, whether or not they are UTF-8.
use esm_protocol::protoparser::datadogsketches::SketchPayload;
use esm_protocol::protoparser::datadogv2::Request;

/// A length-delimited field.
fn field(num: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![num << 3 | 2, u8::try_from(data.len()).unwrap()];
    out.extend_from_slice(data);
    out
}

#[test]
fn series_strings_keep_their_bytes() {
    let resource = [field(1, b"t\xff"), field(2, b"n\xfe")].concat();
    let series = [field(1, &resource), field(2, b"m\xff"), field(3, b"k:\xfe"), field(7, b"s\xff")].concat();
    let req = Request::unmarshal_protobuf(&field(1, &series)).unwrap();
    let got = format!("{:?}", req.series);
    assert!(!got.contains('\u{fffd}'), "{got}");
    let s = &req.series[0];
    assert_eq!(AsRef::<[u8]>::as_ref(&s.metric), b"m\xff");
    assert_eq!(AsRef::<[u8]>::as_ref(&s.tags[0]), b"k:\xfe");
    assert_eq!(AsRef::<[u8]>::as_ref(&s.resources[0].r#type), b"t\xff");
    assert_eq!(AsRef::<[u8]>::as_ref(&s.resources[0].name), b"n\xfe");
    assert_eq!(AsRef::<[u8]>::as_ref(&s.source_type_name), b"s\xff");
}

#[test]
fn sketch_strings_keep_their_bytes() {
    let sketch = [field(1, b"m\xff"), field(2, b"h\xfe"), field(4, b"k:\xfd")].concat();
    let payload = SketchPayload::unmarshal_protobuf(&field(1, &sketch)).unwrap();
    let s = &payload.sketches[0];
    assert_eq!(AsRef::<[u8]>::as_ref(&s.metric), b"m\xff");
    assert_eq!(AsRef::<[u8]>::as_ref(&s.host), b"h\xfe");
    assert_eq!(AsRef::<[u8]>::as_ref(&s.tags[0]), b"k:\xfd");
}
