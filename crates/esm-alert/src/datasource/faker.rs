//! Queriers with canned results, for tests.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use esm_gotemplate::time::Time;
use esm_http::client::Request;
use esm_http::url::Url;
use esm_util::contextutil::Context;
use parking_lot::Mutex;

use super::{Metric, Querier, QuerierBuilder, QuerierParams, QueryResult};

#[derive(Clone, Default)]
struct State {
    metrics: Vec<Metric>,
    err: Option<String>,
    is_partial: Option<bool>,
}

/// Returns the same result for every query. Clones share it.
#[derive(Clone, Default)]
pub struct FakeQuerier(Arc<Mutex<State>>);

fn fake_request() -> Request {
    Request::from_url("POST", Url { path: "foo.com".to_owned(), ..Url::default() })
}

impl FakeQuerier {
    pub fn set_err(&self, err: Option<&str>) {
        self.0.lock().err = err.map(str::to_owned);
    }

    pub fn set_partial_response(&self, is_partial: bool) {
        self.0.lock().is_partial = Some(is_partial);
    }

    pub fn reset(&self) {
        *self.0.lock() = State::default();
    }

    pub fn add(&self, metrics: impl IntoIterator<Item = Metric>) {
        self.0.lock().metrics.extend(metrics);
    }
}

impl Querier for FakeQuerier {
    fn query(&self, _ctx: &Context, _query: &str, _ts: Time) -> Result<(QueryResult, Request)> {
        let state = self.0.lock().clone();
        match state.err {
            Some(err) => Err(anyhow!(err)),
            None => {
                let result = QueryResult { data: state.metrics, is_partial: state.is_partial, series_fetched: None };
                Ok((result, fake_request()))
            }
        }
    }

    fn query_range(&self, ctx: &Context, query: &str, _from: Time, to: Time) -> Result<QueryResult> {
        Ok(self.query(ctx, query, to)?.0)
    }
}

impl QuerierBuilder for FakeQuerier {
    fn build_with_params(&self, _params: QuerierParams) -> Arc<dyn Querier> {
        Arc::new(self.clone())
    }
}

/// Has a result for each expression.
#[derive(Clone, Default)]
pub struct FakeQuerierWithRegistry(Arc<Mutex<HashMap<String, Vec<Metric>>>>);

impl FakeQuerierWithRegistry {
    pub fn set(&self, key: &str, metrics: impl IntoIterator<Item = Metric>) {
        self.0.lock().insert(key.to_owned(), metrics.into_iter().collect());
    }

    pub fn reset(&self) {
        self.0.lock().clear();
    }
}

impl Querier for FakeQuerierWithRegistry {
    fn query(&self, _ctx: &Context, query: &str, _ts: Time) -> Result<(QueryResult, Request)> {
        let data = self.0.lock().get(query).cloned().unwrap_or_default();
        Ok((QueryResult { data, ..QueryResult::default() }, fake_request()))
    }

    fn query_range(&self, ctx: &Context, query: &str, _from: Time, to: Time) -> Result<QueryResult> {
        Ok(self.query(ctx, query, to)?.0)
    }
}

impl QuerierBuilder for FakeQuerierWithRegistry {
    fn build_with_params(&self, _params: QuerierParams) -> Arc<dyn Querier> {
        Arc::new(self.clone())
    }
}

/// Answers after a delay, or once the context is canceled.
#[derive(Clone, Default)]
pub struct FakeQuerierWithDelay {
    pub querier: FakeQuerier,
    pub delay: Duration,
}

impl Querier for FakeQuerierWithDelay {
    fn query(&self, ctx: &Context, query: &str, ts: Time) -> Result<(QueryResult, Request)> {
        ctx.wait_timeout(self.delay);
        self.querier.query(ctx, query, ts)
    }

    fn query_range(&self, ctx: &Context, query: &str, from: Time, to: Time) -> Result<QueryResult> {
        self.querier.query_range(ctx, query, from, to)
    }
}

impl QuerierBuilder for FakeQuerierWithDelay {
    fn build_with_params(&self, _params: QuerierParams) -> Arc<dyn Querier> {
        Arc::new(self.clone())
    }
}
