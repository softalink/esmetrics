//! Tenants given by labels, for requests to `/insert/multitenant/`. The file is compiled into `esinsert`, too.
use esm_http::auth::Token;
use esm_protocol::prompb::Label;

/// Returns 0 for invalid numbers.
fn parse_uint32(s: &[u8]) -> u32 {
    let digits = std::str::from_utf8(s).ok().filter(|s| s.bytes().all(|b| b.is_ascii_digit()));
    digits.and_then(|s| s.parse().ok()).unwrap_or(0)
}

/// Returns `at`, or the tenant from the labels `vm_account_id` and `vm_project_id` if it is `None`.
///
/// These labels are removed then.
pub(crate) fn local_auth_token(at: Option<Token>, labels: &mut Vec<Label<'_>>) -> Token {
    if let Some(at) = at {
        return at;
    }
    let mut at = Token { account_id: 0, project_id: 0 };
    labels.retain(|label| {
        match label.name.as_ref() {
            b"vm_account_id" => at.account_id = parse_uint32(&label.value),
            b"vm_project_id" => at.project_id = parse_uint32(&label.value),
            // These labels are kept for backwards compatibility.
            b"VictoriaMetrics_AccountID" => {
                at.account_id = parse_uint32(&label.value);
                return true;
            }
            b"VictoriaMetrics_ProjectID" => {
                at.project_id = parse_uint32(&label.value);
                return true;
            }
            _ => return true,
        }
        false
    });
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ids() {
        for (s, want) in [
            ("0", 0),
            ("12", 12),
            ("0012", 12),
            ("4294967295", u32::MAX),
            ("4294967296", 0),
            ("", 0),
            ("+1", 0),
            ("-1", 0),
            ("1a", 0),
        ] {
            assert_eq!(parse_uint32(s.as_bytes()), want, "{s:?}");
        }
        assert_eq!(parse_uint32(&[0xff]), 0);
    }
}
