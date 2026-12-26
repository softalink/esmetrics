//! Signature version 4, <https://docs.aws.amazon.com/general/latest/gr/sigv4-signed-request-examples.html>.
use std::fmt::Write;

use anyhow::Result;
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use vm_runtime::panicf;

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

pub(super) fn new_signed_get_request_with_time(
    api_url: &str,
    service: &str,
    region: &str,
    creds: &Credentials,
    unix_secs: u64,
) -> Result<Request> {
    let mut request = Request::get(api_url)
        .map_err(|e| e.context(format!("cannot create http request with given apiURL: {api_url}")))?;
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
    let (year, month, day) = crate::civil_date(unix_secs / 86400);
    let secs = unix_secs % 86400;
    let datestamp = format!("{year:04}{month:02}{day:02}");
    let amzdate = format!("{datestamp}T{:02}{:02}{:02}Z", secs / 3600, secs % 3600 / 60, secs % 60);
    // AWS wants spaces as %20.
    let query = request.url.query().encode().replace('+', "%20");
    let canonical_headers = format!("host:{}\nx-amz-date:{amzdate}\n", request.url.host);
    let signed_headers = "host;x-amz-date";
    let canonical_request = [
        request.method.as_str(),
        &request.url.path,
        &query,
        &canonical_headers,
        signed_headers,
        payload_hash,
    ]
    .join("\n");
    let algorithm = "AWS4-HMAC-SHA256";
    let scope = format!("{datestamp}/{region}/{service}/aws4_request");
    let string_to_sign = [algorithm, &amzdate, &scope, &hash_hex(canonical_request.as_bytes())].join("\n");
    let key = hmac(format!("AWS4{}", creds.secret_access_key).as_bytes(), &datestamp);
    let key = [region, service, "aws4_request"].iter().fold(key, |key, data| hmac(&key, data));
    let signature = hex(&hmac(&key, &string_to_sign));

    request.headers.set("x-amz-date", &amzdate);
    request.headers.set(
        "Authorization",
        &format!(
            "{algorithm} Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
            creds.access_key_id
        ),
    );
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
}
