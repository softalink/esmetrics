//! The errors of requests to storage nodes, which differ in what happens after them.
use std::fmt;
use std::io;

use esm_http::handshake;
use esm_http::httpserver::{ErrorWithStatusCode, with_status_code};
use esm_rpc::esselectapi::ContextError;

macro_rules! error_type {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug)]
        pub(super) struct $name(pub(super) String);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl std::error::Error for $name {}
    };
}

error_type! {
    /// The error reported by a storage node (`errRemote`).
    RemoteError
}
error_type! {
    /// A complexity limit of `vmselect` is exceeded (`limitExceededErr`).
    LimitExceededError
}

/// The received data cannot be stored in the file for temporary blocks, for example, since the disk is full (`tmpBlocksFileErr`).
#[derive(Clone, Copy, Debug)]
pub(super) struct TmpBlocksFileError;

impl fmt::Display for TmpBlocksFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cannot write MetricBlock to temporary blocks file")
    }
}

impl std::error::Error for TmpBlocksFileError {}

/// The storage node cannot be reached (`errCannotObtainConn`).
#[derive(Clone, Copy, Debug)]
pub(super) struct CannotObtainConnError;

impl fmt::Display for CannotObtainConnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("cannot obtain connection from a pool")
    }
}

impl std::error::Error for CannotObtainConnError {}

/// The error message received from a storage node.
pub(super) fn new_remote_error(msg: &[u8]) -> anyhow::Error {
    let msg = String::from_utf8_lossy(msg).into_owned();
    let is_unavailable = msg.contains("denyQueriesOutsideRetention");
    let err = anyhow::Error::new(RemoteError(msg));
    if is_unavailable { unavailable(err) } else { err }
}

/// Lets the client know that the request may be repeated.
pub(super) fn unavailable(err: anyhow::Error) -> anyhow::Error {
    with_status_code(err, 503)
}

/// `errors.As`. The contexts of an error are typed too, so [`TmpBlocksFileError`] and [`CannotObtainConnError`] are found as well.
pub(super) fn find<T: std::error::Error + Send + Sync + 'static>(err: &anyhow::Error) -> Option<&T> {
    if let Some(e) = err.downcast_ref::<T>() {
        return Some(e);
    }
    err.chain().find_map(|e| {
        let nested = e.downcast_ref::<ErrorWithStatusCode>().and_then(|e| find(&e.err));
        e.downcast_ref::<T>().or(nested)
    })
}

fn io_errors(err: &anyhow::Error) -> impl Iterator<Item = &io::Error> {
    err.chain().filter_map(|e| e.downcast_ref::<io::Error>())
}

/// Whether the time of the request is over.
pub(super) fn is_timeout(err: &anyhow::Error) -> bool {
    io_errors(err).any(|e| e.kind() == io::ErrorKind::TimedOut)
        || find::<ContextError>(err) == Some(&ContextError::DeadlineExceeded)
}

/// Whether the node has closed the connection. This is usual for connections of the pool after a restart of the node.
/// See <https://github.com/VictoriaMetrics/VictoriaMetrics/issues/10314>
pub(super) fn is_conn_closed(err: &anyhow::Error) -> bool {
    handshake::is_eof(err)
        || io_errors(err).any(|e| {
            matches!(
                e.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted
            )
        })
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;

    use super::*;

    #[test]
    fn finds_nested_errors() {
        let remote = new_remote_error(b"foo").context("bar").context("baz");
        assert_eq!(find::<RemoteError>(&remote).unwrap().0, "foo");
        assert_eq!(format!("{remote:#}"), "baz: bar: foo");
        assert!(find::<LimitExceededError>(&remote).is_none());

        let nested = new_remote_error(b"see -denyQueriesOutsideRetention").context("bar");
        assert!(find::<ErrorWithStatusCode>(&nested).is_some());
        assert!(find::<RemoteError>(&nested).is_some());

        let err = anyhow!("disk is full").context(TmpBlocksFileError).context("bar");
        assert!(find::<TmpBlocksFileError>(&err).is_some() && find::<TmpBlocksFileError>(&unavailable(err)).is_some());
        let err = anyhow!("refused").context(CannotObtainConnError);
        assert!(find::<CannotObtainConnError>(&err.context("foo")).is_some());
    }

    #[test]
    fn classifies_io_errors() {
        let err = |kind| anyhow::Error::from(io::Error::from(kind)).context("foo");
        assert!(is_timeout(&err(io::ErrorKind::TimedOut)) && !is_timeout(&err(io::ErrorKind::BrokenPipe)));
        assert!(is_timeout(&anyhow::Error::from(ContextError::DeadlineExceeded).context("foo")));
        assert!(is_conn_closed(&err(io::ErrorKind::BrokenPipe)) && !is_conn_closed(&err(io::ErrorKind::UnexpectedEof)));
        let (_, eof) = handshake::read_full(&mut io::empty(), &mut [0]).unwrap_err();
        assert!(is_conn_closed(&eof.into()));
    }
}
