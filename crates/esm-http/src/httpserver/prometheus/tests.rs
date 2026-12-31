use anyhow::anyhow;

use super::*;
use crate::httpserver::ErrorWithStatusCode;

fn send(err: anyhow::Error) -> (u16, String) {
    let mut w = ResponseWriter::recorder();
    send_prometheus_error(&mut w, &Request::new("GET", "/").unwrap(), &err);
    (w.status(), String::from_utf8(w.body().to_vec()).unwrap())
}

/// Go finds both wrappers wherever they are in the chain (`errors.As`).
#[test]
fn unwraps_nested_errors_like_go() {
    let readable = |err: anyhow::Error| anyhow::Error::from(UserReadableError { err });
    let with_503 = |err: anyhow::Error| anyhow::Error::from(ErrorWithStatusCode { err, status_code: 503 });
    let json =
        |status: u16, msg: &str| (status, format!(r#"{{"status":"error","errorType":"{status}","error":"{msg}"}}"#));

    assert_eq!(send(readable(with_503(anyhow!("inner")))), json(503, "inner"));
    assert_eq!(send(with_503(readable(anyhow!("inner")).context("outer"))), json(503, "inner"));
    assert_eq!(send(readable(with_503(anyhow!("inner"))).context("outer")), json(503, "inner"));
    assert_eq!(send(with_503(anyhow!("inner")).context("outer")), json(503, "outer: inner"));
    assert_eq!(send(readable(anyhow!("inner")).context("outer")), json(422, "inner"));
}

/// The exact bytes of Go's `prometheus_error_response.qtpl`.
#[test]
fn error_body_matches_go() {
    let (status, body) = send(anyhow!("cannot parse \"q<'\n"));
    assert_eq!(status, 422);
    assert_eq!(body, r#"{"status":"error","errorType":"422","error":"cannot parse \"q\u003c\u0027\n"}"#);
}
