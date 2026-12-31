//! Signature version 4, <https://docs.aws.amazon.com/general/latest/gr/sigv4-signed-request-examples.html>.
use std::fmt::Write;

use anyhow::Result;
use esm_runtime::{panicf, redact};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};

use super::config::Credentials;
use crate::client::Request;

fn hex(data: &[u8]) -> String {
    data.iter().fold(String::with_capacity(data.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// The hex SHA-256 of `data`, the payload hash of a signed request.
pub fn hash_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn hmac(key: &[u8], data: &str) -> Vec<u8> {
    let Ok(mut h) = Hmac::<Sha256>::new_from_slice(key) else { panicf!("BUG: HMAC accepts any key length") };
    h.update(data.as_bytes());
    h.finalize().into_bytes().to_vec()
}

/// The date and the time of a request.
fn amz_dates(unix_secs: u64) -> (String, String) {
    let (year, month, day) = crate::civil_date(unix_secs / 86400);
    let secs = unix_secs % 86400;
    let datestamp = format!("{year:04}{month:02}{day:02}");
    let amzdate = format!("{datestamp}T{:02}{:02}{:02}Z", secs / 3600, secs % 3600 / 60, secs % 60);
    (datestamp, amzdate)
}

/// The sorted query string. AWS wants spaces as %20.
fn canonical_query(request: &Request) -> String {
    request.url.query().encode().replace('+', "%20")
}

/// The `Authorization` header. `scope` is `date/region/service/aws4_request`.
fn authorization(
    canonical_request: &str,
    signed_headers: &str,
    amzdate: &str,
    scope: &str,
    access_key: &str,
    secret_key: &str,
) -> String {
    let algorithm = "AWS4-HMAC-SHA256";
    let string_to_sign = [algorithm, amzdate, scope, &hash_hex(canonical_request.as_bytes())].join("\n");
    let key = format!("AWS4{secret_key}").into_bytes();
    let key = scope.split('/').fold(key, |key, data| hmac(&key, data));
    let signature = hex(&hmac(&key, &string_to_sign));
    format!("{algorithm} Credential={access_key}/{scope}, SignedHeaders={signed_headers}, Signature={signature}")
}

/// The credentials for [`sign_all_headers`].
#[derive(Clone, Copy)]
pub struct SigningCredentials<'a> {
    pub access_key: &'a str,
    pub secret_key: &'a str,
    /// Empty for long-term credentials.
    pub token: &'a str,
}

/// Signs `request` with all its headers, as S3 requires. The path is signed as it is sent.
///
/// `payload_hash` is the hex SHA-256 of the body, or `UNSIGNED-PAYLOAD`.
pub fn sign_all_headers(
    request: &mut Request,
    service: &str,
    region: &str,
    payload_hash: &str,
    creds: SigningCredentials<'_>,
    unix_secs: u64,
) {
    let (datestamp, amzdate) = amz_dates(unix_secs);
    request.headers.remove("Authorization");
    request.headers.set("X-Amz-Date", &amzdate);
    if !creds.token.is_empty() {
        request.headers.set("X-Amz-Security-Token", creds.token);
    }
    let mut headers = std::collections::BTreeMap::<String, String>::new();
    for (name, value) in request.headers.iter().chain([("host", request.effective_host())]) {
        // The transport writes the line breaks as spaces, and sequences of spaces are signed as one.
        let value = value.split([' ', '\r', '\n']).filter(|v| !v.is_empty()).collect::<Vec<_>>().join(" ");
        headers.entry(name.to_ascii_lowercase()).and_modify(|v| *v = format!("{v},{value}")).or_insert(value);
    }
    let canonical_headers: String = headers.iter().map(|(name, value)| format!("{name}:{value}\n")).collect();
    let signed_headers = headers.keys().map(String::as_str).collect::<Vec<_>>().join(";");
    let path = match request.url.escaped_path() {
        p if p.is_empty() => "/".to_owned(),
        p => p,
    };
    let query = canonical_query(request);
    let canonical_request =
        [&request.method, &path, &query, &canonical_headers, &signed_headers, payload_hash].join("\n");
    let scope = format!("{datestamp}/{region}/{service}/aws4_request");
    let authorization =
        authorization(&canonical_request, &signed_headers, &amzdate, &scope, creds.access_key, creds.secret_key);
    request.headers.set("Authorization", &authorization);
}

pub(super) fn new_signed_get_request_with_time(
    api_url: &str,
    service: &str,
    region: &str,
    creds: &Credentials,
    unix_secs: u64,
) -> Result<Request> {
    let mut request = Request::get(api_url)
        .map_err(|e| e.context(format!("cannot create http request with given apiURL: {}", redact::url(api_url))))?;
    sign_request_with_time(&mut request, service, region, &hash_hex(b""), creds, unix_secs);
    Ok(request)
}

/// Adds the `x-amz-date`, `Authorization` and security token headers.
pub(super) fn sign_request_with_time(
    request: &mut Request,
    service: &str,
    region: &str,
    payload_hash: &str,
    creds: &Credentials,
    unix_secs: u64,
) {
    let (datestamp, amzdate) = amz_dates(unix_secs);
    let query = canonical_query(request);
    let canonical_headers = format!("host:{}\nx-amz-date:{amzdate}\n", request.url.host);
    let signed_headers = "host;x-amz-date";
    let canonical_request =
        [request.method.as_str(), &request.url.path, &query, &canonical_headers, signed_headers, payload_hash]
            .join("\n");
    let authorization = authorization(
        &canonical_request,
        signed_headers,
        &amzdate,
        &format!("{datestamp}/{region}/{service}/aws4_request"),
        &creds.access_key_id,
        &creds.secret_access_key,
    );
    request.headers.set("x-amz-date", &amzdate);
    request.headers.set("Authorization", &authorization);
    if !creds.token.is_empty() {
        request.headers.set("X-Amz-Security-Token", &creds.token);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_signed_request() {
        let f = |api_url: &str, expected: &str| {
            let creds = Credentials {
                access_key_id: "fake-access-key".repeat(2),
                secret_access_key: "foobar".repeat(10),
                ..Credentials::default()
            };
            let request = new_signed_get_request_with_time(api_url, "ec2", "us-east-1", &creds, 0).unwrap();
            assert_eq!(request.headers.value("Authorization"), expected);
        };
        f(
            "https://ec2.amazonaws.com/?Action=DescribeRegions&Version=2013-10-15",
            "AWS4-HMAC-SHA256 Credential=fake-access-keyfake-access-key/19700101/us-east-1/ec2/aws4_request, SignedHeaders=host;x-amz-date, Signature=e6c0f635693173f83eea9f443ae364d9099c98b0f5e7b1356e7cfc9c742daea2",
        );
    }
    // The expected signatures come from aws/signer/v4 of the AWS SDK for Go with DisableURIPathEscaping, as S3 uses it.
    #[test]
    fn sign_all_headers_like_sdk() {
        let f = |method: &str, url: &str, headers: &[(&str, &str)], token: &str, want: &str| {
            let mut request = Request::new(method, url).unwrap();
            for (name, value) in headers {
                request.headers.add(name, value);
            }
            let creds = SigningCredentials { access_key: "AKID", secret_key: "SECRET", token };
            sign_all_headers(&mut request, "s3", "eu-west-1", &hash_hex(b"body"), creds, 1_700_000_000);
            assert_eq!(request.headers.value("Authorization"), want, "{method} {url}");
        };
        f(
            "GET",
            "https://bucket.s3.eu-west-1.amazonaws.com/a/b%20c%2B%C3%BC?x-id=GetObject",
            &[],
            "",
            "AWS4-HMAC-SHA256 Credential=AKID/20231114/eu-west-1/s3/aws4_request, SignedHeaders=host;x-amz-date, Signature=52bf60b2a36d7b4ecfca606a45d0ff193a3415ddab7c52a8708bcf3434118cb6",
        );
        f(
            "PUT",
            "http://127.0.0.1:9000/bucket/key",
            &[
                ("X-Amz-Content-Sha256", "230d8358dc8e8890b4c58deeb62912ee2f20357ae92a5cc861b98e68fe31acb5"),
                ("X-Amz-Meta-M1", "v   1 "),
                ("Content-Type", "application/octet-stream"),
            ],
            "TOKEN",
            "AWS4-HMAC-SHA256 Credential=AKID/20231114/eu-west-1/s3/aws4_request, SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-date;x-amz-meta-m1;x-amz-security-token, Signature=a49632444420f3b3552347499ee1b8874b700bf08dc74411f532cc2f1236d557",
        );
        f(
            "GET",
            "http://127.0.0.1:9000/bucket?prefix=dir%2Fa%2F&list-type=2&continuation-token=7%20%2B%2F%3D",
            &[],
            "",
            "AWS4-HMAC-SHA256 Credential=AKID/20231114/eu-west-1/s3/aws4_request, SignedHeaders=host;x-amz-date, Signature=7a3daae1ec4ba2e45d09edffd2e195731b3e9a7a6e16287e0b91b1be7fc719f0",
        );
        f(
            "POST",
            "http://127.0.0.1:9000/bucket/key?uploads=",
            &[],
            "",
            "AWS4-HMAC-SHA256 Credential=AKID/20231114/eu-west-1/s3/aws4_request, SignedHeaders=host;x-amz-date, Signature=352cf6cc7c3da2450ca358531e7684046840267d12461347a807867cb5516b3a",
        );
    }
}
