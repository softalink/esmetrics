//! Access to the args of a request, as `searchutil` needs them.

use esm_http::httpserver::Request;
use esm_http::url::Values;
use esm_promql::searchutil::{Deadline, RequestArgs, get_deadline_for_query};

/// The URL query and the form of a request.
pub(crate) struct Args {
    query: Values,
    form: Values,
}

fn all<'a>(values: &'a Values, key: &str) -> Vec<&'a str> {
    values.iter().filter(|(k, _)| *k == key).map(|(_, v)| v).collect()
}

impl Args {
    pub fn new(r: &mut Request) -> Self {
        // Reads a multipart form too, as `r.FormValue` does.
        r.form_value("");
        Self { form: r.form().clone(), query: r.query() }
    }

    /// `r.Form[key]`
    pub fn all(&self, key: &str) -> Vec<String> {
        all(&self.form, key).into_iter().map(str::to_owned).collect()
    }
}

impl RequestArgs for Args {
    fn url_values(&self, key: &str) -> Option<Vec<&str>> {
        self.query.has(key).then(|| all(&self.query, key))
    }

    fn form_values(&self, key: &str) -> Vec<&str> {
        all(&self.form, key)
    }
}

/// The deadline of a Graphite query (`searchutil.GetContextForQuery`), which all the
/// `*_handler` functions take. `start_nanos` is the unix time of the start of the request.
pub fn query_deadline(r: &mut Request, start_nanos: i64) -> Deadline {
    get_deadline_for_query(&Args::new(r), start_nanos)
}
