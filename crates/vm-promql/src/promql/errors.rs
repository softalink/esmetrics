//! The error kinds of `lib/httpserver` which the HTTP layer treats differently.
//!
//! Find them with `err.downcast_ref::<UserReadableError>()`, which works through added context.

use std::fmt;

/// An error whose message is returned to the user without the outer context.
#[derive(Debug)]
pub struct UserReadableError(pub anyhow::Error);

impl fmt::Display for UserReadableError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#}", self.0)
    }
}

impl std::error::Error for UserReadableError {}

/// An invalid request parameter.
#[derive(Debug)]
pub struct InvalidParamError(pub anyhow::Error);

impl fmt::Display for InvalidParamError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#}", self.0)
    }
}

impl std::error::Error for InvalidParamError {}

pub(crate) fn user_readable(err: anyhow::Error) -> anyhow::Error {
    anyhow::Error::new(UserReadableError(err))
}
