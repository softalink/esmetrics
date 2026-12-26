//! `httpserver.ErrorWithStatusCode`, here so that code below the HTTP layer can return it.

/// An error sent to the client with its own HTTP status code instead of 400.
#[derive(Debug)]
pub struct ErrorWithStatusCode {
    pub err: anyhow::Error,
    pub status_code: u16,
}

impl std::fmt::Display for ErrorWithStatusCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:#}", self.err)
    }
}

impl std::error::Error for ErrorWithStatusCode {}
