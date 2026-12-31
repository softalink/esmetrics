//! `lib/tenantmetrics`: counters per tenant.
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, OnceLock};

use esm_runtime::metrics::{Counter, get_or_create_counter};
use esm_runtime::panicf;
use parking_lot::RwLock;

use crate::auth::Token;

/// Counters of one metric keyed by tenant.
pub struct CounterMap {
    metric: &'static str,
    m: LazyLock<RwLock<HashMap<Token, Arc<Counter>>>>,
    /// The counter of requests for multiple tenants.
    mt: OnceLock<Arc<Counter>>,
}

impl CounterMap {
    pub const fn new(metric: &'static str) -> Self {
        Self { metric, m: LazyLock::new(Default::default), mt: OnceLock::new() }
    }

    /// Returns the counter of the tenant `at`.
    pub fn get(&self, at: &Token) -> Arc<Counter> {
        if let Some(counter) = self.m.read().get(at) {
            return Arc::clone(counter);
        }
        let counter = get_or_create_counter(&create_metric_name(self.metric, at));
        self.m.write().insert(*at, Arc::clone(&counter));
        counter
    }

    /// Adds multiple values grouped by tenant.
    pub fn multi_add<'a>(&self, per_tenant_values: impl IntoIterator<Item = (&'a Token, u64)>) {
        for (at, value) in per_tenant_values {
            self.get(at).add(value);
        }
    }

    /// Returns the counter of the tenant `key`; `None` stands for `multitenant`.
    pub fn get_by_tenant(&self, key: Option<&Token>) -> Arc<Counter> {
        match key {
            Some(key) => self.get(key),
            None => {
                let counter = || get_or_create_counter(&create_metric_name_multitenant(self.metric));
                Arc::clone(self.mt.get_or_init(counter))
            }
        }
    }
}

fn create_metric_name(metric: &str, key: &Token) -> String {
    add_labels(metric, &format!(r#"accountID="{}",projectID="{}""#, key.account_id, key.project_id))
}

fn create_metric_name_multitenant(metric: &str) -> String {
    add_labels(metric, r#"accountID="multitenant",projectID="multitenant""#)
}

fn add_labels(metric: &str, labels: &str) -> String {
    if metric.is_empty() {
        panicf!("BUG: metric cannot be empty");
    }
    match metric.strip_suffix('}') {
        Some(metric) => format!("{metric},{labels}}}"),
        // Metric without labels.
        None => format!("{metric}{{{labels}}}"),
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use esm_testutil::with_go_timeout;

    use super::*;

    fn token(account_id: u32, project_id: u32) -> Token {
        Token { account_id, project_id }
    }

    #[test]
    #[should_panic(expected = "BUG: metric cannot be empty")]
    fn create_metric_name_error() {
        create_metric_name("", &Token::default());
    }

    #[test]
    fn create_metric_name_success() {
        let f = |s: &str, at: Token, want: &str| assert_eq!(create_metric_name(s, &at), want, "{s:?}, {at}");
        f("a", token(1, 2), r#"a{accountID="1",projectID="2"}"#);
        f(r#"foo{bar="baz"}"#, token(33, 41), r#"foo{bar="baz",accountID="33",projectID="41"}"#);
        f(r#"foo{bar="baz",a="aa"}"#, token(33, 41), r#"foo{bar="baz",a="aa",accountID="33",projectID="41"}"#);
    }

    #[test]
    fn metric_name_multitenant() {
        let f = |s: &str, want: &str| assert_eq!(create_metric_name_multitenant(s), want);
        f("a", r#"a{accountID="multitenant",projectID="multitenant"}"#);
        f(r#"a{b="c"}"#, r#"a{b="c",accountID="multitenant",projectID="multitenant"}"#);
    }

    #[test]
    fn counter_map() {
        static CM: CounterMap = CounterMap::new("foobar");
        CM.get(&token(1, 2)).inc();
        CM.get(&token(4, 0)).add(12);

        assert_eq!(CM.get(&token(1, 2)).get(), 1);
        assert_eq!(CM.get(&token(4, 0)).get(), 12);
        assert_eq!(CM.get(&Token::default()).get(), 0);
    }

    #[test]
    fn counter_map_concurrent() {
        const CONCURRENCY: u64 = 5;
        let cm = CounterMap::new(r#"aaa{bb="cc"}"#);
        with_go_timeout(Duration::from_secs(1), || {
            std::thread::scope(|s| {
                for _ in 0..CONCURRENCY {
                    s.spawn(|| {
                        for _ in 0..10 {
                            cm.get(&token(1, 2)).inc();
                            assert_eq!(cm.get(&token(3, 4)).get(), 0);
                            cm.get(&token(1, 3)).add(5);
                        }
                    });
                }
            });
        });
        assert_eq!(cm.get(&token(1, 2)).get(), CONCURRENCY * 10);
        assert_eq!(cm.get(&token(1, 3)).get(), CONCURRENCY * 10 * 5);
    }
}
