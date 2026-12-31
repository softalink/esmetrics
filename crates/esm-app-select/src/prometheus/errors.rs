//! Conversion of query errors to the ones which `esm-http` knows how to send.
use esm_http::httpserver::{self, ErrorWithStatusCode};
use esm_promql::promql;

/// Converts the errors of the query engine to their counterparts of `lib/httpserver`.
pub(super) fn to_http_error(err: anyhow::Error) -> anyhow::Error {
    // The conversion replaces the source error, so the context added to it must be restored.
    let is_known = |e: &(dyn std::error::Error + 'static)| {
        e.is::<promql::UserReadableError>() || e.is::<promql::InvalidParamError>()
    };
    let contexts: Vec<String> = err.chain().take_while(|e| !is_known(*e)).map(ToString::to_string).collect();
    let converted = match err.downcast::<promql::UserReadableError>() {
        Ok(e) => httpserver::UserReadableError { err: to_http_error(e.0) }.into(),
        Err(err) => match err.downcast::<promql::InvalidParamError>() {
            Ok(e) => httpserver::invalid_param_error(e.0),
            Err(err) => return err,
        },
    };
    contexts.into_iter().rev().fold(converted, |err, context| err.context(context))
}

/// Whether the request failed because its client is gone. Such errors must be neither counted nor logged.
pub fn is_canceled(err: &anyhow::Error) -> bool {
    err.chain().any(|e| {
        e.is::<promql::CanceledError>()
            || e.downcast_ref::<httpserver::UserReadableError>().is_some_and(|e| is_canceled(&e.err))
            || e.downcast_ref::<ErrorWithStatusCode>().is_some_and(|e| is_canceled(&e.err))
            || e.downcast_ref::<promql::UserReadableError>().is_some_and(|e| is_canceled(&e.0))
    })
}

#[cfg(test)]
mod tests {
    use anyhow::anyhow;
    use esm_http::httpserver::{Request, ResponseWriter, send_prometheus_error};

    use super::*;

    fn send(err: &anyhow::Error) -> (u16, String) {
        let mut w = ResponseWriter::recorder();
        send_prometheus_error(&mut w, &Request::new("GET", "/").unwrap(), err);
        (w.status(), String::from_utf8(w.body().to_vec()).unwrap())
    }

    #[test]
    fn converts_errors() {
        // Only the inner message is shown to the user, but the whole one is logged.
        let err = promql::UserReadableError(anyhow!("bar").context("foo"));
        let err = to_http_error(anyhow::Error::new(err).context("inner")).context("outer");
        assert_eq!(format!("{err:#}"), "outer: inner: foo: bar");
        assert_eq!(send(&err), (422, r#"{"status":"error","errorType":"422","error":"foo: bar"}"#.to_owned()));

        let err = to_http_error(promql::InvalidParamError(anyhow!("bar")).into()).context("outer");
        assert_eq!(send(&err), (400, r#"{"status":"error","errorType":"400","error":"outer: bar"}"#.to_owned()));

        let err = to_http_error(anyhow!("bar").context("foo"));
        assert_eq!(send(&err), (422, r#"{"status":"error","errorType":"422","error":"foo: bar"}"#.to_owned()));
    }

    #[test]
    fn detects_canceled_requests() {
        let canceled = || anyhow::Error::new(promql::CanceledError).context("foo");
        assert!(is_canceled(&canceled()));
        let err = to_http_error(promql::UserReadableError(canceled()).into()).context("bar");
        assert!(is_canceled(&err));
        assert!(!is_canceled(&anyhow!("context canceled")));
    }
}
