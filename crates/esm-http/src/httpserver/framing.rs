//! The headers which delimit the body of a request.

/// What `Content-Length` and `Transfer-Encoding` say about a body. Whatever a proxy in front could
/// read in another way is rejected, since requests could be smuggled past it.
#[derive(Clone, Copy, Debug, Default)]
pub struct BodyFraming {
    pub length: Option<u64>,
    /// Takes precedence over `length`.
    pub chunked: bool,
}

impl BodyFraming {
    /// Takes the header into account if it is about the framing. Returns the status code of the
    /// response if the request must be rejected.
    pub fn add_header(&mut self, name: &str, value: &str) -> Result<(), u16> {
        if name.eq_ignore_ascii_case("Content-Length") {
            let n = value.bytes().all(|b| b.is_ascii_digit()).then(|| value.parse().ok()).flatten();
            match n {
                Some(n) if self.length.is_none_or(|l| l == n) => self.length = Some(n),
                _ => return Err(400),
            }
        } else if name.eq_ignore_ascii_case("Transfer-Encoding") {
            if !value.eq_ignore_ascii_case("chunked") || self.chunked {
                return Err(501);
            }
            self.chunked = true;
        }
        Ok(())
    }
}
