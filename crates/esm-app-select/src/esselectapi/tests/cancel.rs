//! Closed connections, cancel markers and unsupported calls.
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use crossbeam_channel::{Receiver, Sender, bounded};
use esm_http::handshake::CANCEL_REQUEST_MARKER;

use super::*;

/// Every API call blocks until the context is canceled.
struct Blocking {
    called: Sender<()>,
    canceled: Sender<ContextError>,
    /// Blocks in `next_block` instead of `init_search`.
    cancel_in_next_block: bool,
}

impl Blocking {
    fn wait_canceled<T>(&self, ctx: &Context) -> Result<T> {
        let _ = self.called.send(());
        let err = ctx.wait();
        let _ = self.canceled.send(err);
        bail!(err)
    }
}

struct BlockingBlocks<'a>(&'a Blocking);

impl BlockIterator for BlockingBlocks<'_> {
    fn next_block(&mut self, ctx: &Context, _: &mut Vec<u8>) -> Result<bool> {
        self.0.wait_canceled(ctx)
    }
}

impl Api for Blocking {
    fn init_search<'a>(&'a self, ctx: &Context, _: &Tracer, _: &SearchQuery) -> Result<Box<dyn BlockIterator + 'a>> {
        if self.cancel_in_next_block {
            return Ok(Box::new(BlockingBlocks(self)));
        }
        self.wait_canceled(ctx)
    }

    fn search_metric_names(&self, ctx: &Context, _: &Tracer, _: &SearchQuery) -> Result<Vec<Vec<u8>>> {
        self.wait_canceled(ctx)
    }

    fn label_values(&self, ctx: &Context, _: &Tracer, _: &SearchQuery, _: &[u8], _: usize) -> Result<Vec<Vec<u8>>> {
        self.wait_canceled(ctx)
    }

    fn tag_value_suffixes(
        &self,
        ctx: &Context,
        _: &Tracer,
        _: u32,
        _: u32,
        _: TimeRange,
        _: &[u8],
        _: &[u8],
        _: u8,
        _: usize,
    ) -> Result<Vec<Vec<u8>>> {
        self.wait_canceled(ctx)
    }

    fn label_names(&self, ctx: &Context, _: &Tracer, _: &SearchQuery, _: usize) -> Result<Vec<Vec<u8>>> {
        self.wait_canceled(ctx)
    }

    fn series_count(&self, ctx: &Context, _: &Tracer, _: u32, _: u32) -> Result<u64> {
        self.wait_canceled(ctx)
    }

    fn tsdb_status(&self, ctx: &Context, _: &Tracer, _: &SearchQuery, _: &[u8], _: usize) -> Result<TsdbStatus> {
        self.wait_canceled(ctx)
    }

    fn delete_series(&self, ctx: &Context, _: &Tracer, _: &SearchQuery) -> Result<usize> {
        self.wait_canceled(ctx)
    }

    fn register_metric_names(&self, ctx: &Context, _: &Tracer, _: &[MetricRow]) -> Result<()> {
        self.wait_canceled(ctx)
    }

    fn tenants(&self, ctx: &Context, _: &Tracer, _: TimeRange) -> Result<Vec<String>> {
        self.wait_canceled(ctx)
    }

    fn metric_names_usage_stats(
        &self,
        ctx: &Context,
        _: &Tracer,
        _: Option<&TenantToken>,
        _: usize,
        _: i64,
        _: &str,
    ) -> Result<StatsResult> {
        self.wait_canceled(ctx)
    }

    fn reset_metric_names_usage_stats(&self, _: &Tracer) -> Result<()> {
        bail!("not monitored")
    }

    fn metadata_records(
        &self,
        ctx: &Context,
        _: &Tracer,
        _: Option<&TenantToken>,
        _: usize,
        _: &[u8],
    ) -> Result<Vec<Arc<metricsmetadata::Row>>> {
        self.wait_canceled(ctx)
    }
}

/// Makes a call, waits until the server calls the API, closes the connection and checks that
/// this cancels the call.
fn check_canceled_by_close(rpc_name: &str, cancel_in_next_block: bool, write_args: impl FnOnce(&Client)) {
    let (called, called_rx) = bounded(1);
    let (canceled, canceled_rx): (_, Receiver<ContextError>) = bounded(1);
    let s = start_server(Box::new(Blocking { called, canceled, cancel_in_next_block }));
    let c = Client::new(&s);

    c.write_rpc_name(rpc_name, 60);
    write_args(&c);
    called_rx.recv_timeout(Duration::from_secs(5)).expect("timed out while waiting for API call");
    c.close();
    let err = canceled_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap_or_else(|_| panic!("{rpc_name}: API call wasn't canceled after closing conn"));
    assert_eq!(err, ContextError::Canceled, "{rpc_name}: unexpected ctx error");
    s.must_stop();
}

#[test]
fn closed_conn() {
    let f = |rpc_name: &str, write_args: fn(&Client)| check_canceled_by_close(rpc_name, false, write_args);

    f("searchMetricNames_v3", |c| c.write_search_query(&new_search_query()));
    f("labelValues_v5", |c| {
        c.write_bytes(b"label");
        c.write_search_query(&new_search_query());
        c.write_u32(10);
    });
    f("tagValueSuffixes_v4", |c| {
        c.write_u32(1);
        c.write_u32(2);
        c.write_u64(0);
        c.write_u64(1000);
        c.write_bytes(b"key");
        c.write_bytes(b"prefix");
        c.write(b".");
        c.write_u32(10);
    });
    f("labelNames_v5", |c| {
        c.write_search_query(&new_search_query());
        c.write_u32(10);
    });
    f("seriesCount_v4", |c| {
        c.write_u32(1);
        c.write_u32(2);
    });
    f("tsdbStatus_v6", |c| {
        c.write_search_query(&new_search_query());
        c.write_bytes(b"label");
        c.write_u32(10);
    });
    f("deleteSeries_v5", |c| c.write_search_query(&new_search_query()));
    f("registerMetricNames_v3", |c| {
        c.write_u64(1);
        c.write_bytes(b"m1");
        c.write_u64(123);
    });
    f("tenants_v1", |c| {
        c.write_u64(0);
        c.write_u64(1000);
    });
    f("metricNamesUsageStats_v1", |c| {
        c.write_bool(false);
        c.write_u32(10);
        c.write_i64(5);
        c.write_bytes(b"m*");
    });
    f("searchMetadata_v1", |c| {
        c.write_bool(false);
        c.write_u32(10);
        c.write_bytes(b"m1");
    });
}

#[test]
fn search_v7_closed_conn() {
    let f = |cancel_in_next_block| {
        check_canceled_by_close("search_v7", cancel_in_next_block, |c| {
            c.write_search_query(&new_search_query());
        });
    };
    f(false);
    f(true);
}

/// The clients keep their connections open, so only the server itself can end these.
#[test]
fn stop_ends_idle_connections_and_running_requests() {
    let (called, called_rx) = bounded(1);
    let (canceled, canceled_rx) = bounded(1);
    let s = start_server(Box::new(Blocking { called, canceled, cancel_in_next_block: false }));
    // Its handshake is complete, so the server waits for a request.
    let _idle = Client::new(&s);
    let busy = Client::new(&s);
    busy.write_rpc_name("seriesCount_v4", 60);
    busy.write_u32(1);
    busy.write_u32(2);
    called_rx.recv_timeout(Duration::from_secs(5)).expect("timed out while waiting for API call");

    let (stopped, stopped_rx) = bounded(1);
    std::thread::spawn(move || {
        s.must_stop();
        stopped.send(()).unwrap();
    });
    let err = canceled_rx.recv_timeout(Duration::from_secs(5)).expect("the request wasn't canceled");
    assert_eq!(err, ContextError::Canceled);
    stopped_rx.recv_timeout(Duration::from_secs(5)).expect("the server doesn't stop");
}

/// Yields blocks until it is canceled or a second has passed.
struct EndlessBlocks<'a> {
    block_idx: usize,
    stop: Instant,
    api: &'a Endless,
}

impl BlockIterator for EndlessBlocks<'_> {
    fn next_block(&mut self, ctx: &Context, dst: &mut Vec<u8>) -> Result<bool> {
        if ctx.err().is_some() {
            self.api.state.lock().0 = true;
            return Ok(false);
        }
        if Instant::now() >= self.stop {
            return Ok(false);
        }
        dst.clear();
        dst.extend_from_slice(format!("block-{:09}", self.block_idx).as_bytes());
        self.block_idx += 1;
        Ok(true)
    }
}

impl Drop for EndlessBlocks<'_> {
    fn drop(&mut self) {
        self.api.state.lock().1 = true;
    }
}

/// Only `init_search` is used. The state is (canceled, closed).
#[derive(Clone, Default)]
struct Endless {
    state: Arc<Mutex<(bool, bool)>>,
}

macro_rules! unused {
    ($(fn $name:ident(&self $(, $arg:ty)*) -> $ret:ty;)*) => { $(
        fn $name(&self $(, _: $arg)*) -> Result<$ret> {
            bail!("unused")
        }
    )* };
}

impl Api for Endless {
    fn init_search<'a>(&'a self, _: &Context, _: &Tracer, _: &SearchQuery) -> Result<Box<dyn BlockIterator + 'a>> {
        *self.state.lock() = (false, false);
        let stop = Instant::now() + Duration::from_secs(1);
        Ok(Box::new(EndlessBlocks { block_idx: 0, stop, api: self }))
    }

    unused! {
        fn search_metric_names(&self, &Context, &Tracer, &SearchQuery) -> Vec<Vec<u8>>;
        fn label_values(&self, &Context, &Tracer, &SearchQuery, &[u8], usize) -> Vec<Vec<u8>>;
        fn label_names(&self, &Context, &Tracer, &SearchQuery, usize) -> Vec<Vec<u8>>;
        fn series_count(&self, &Context, &Tracer, u32, u32) -> u64;
        fn tsdb_status(&self, &Context, &Tracer, &SearchQuery, &[u8], usize) -> TsdbStatus;
        fn delete_series(&self, &Context, &Tracer, &SearchQuery) -> usize;
        fn register_metric_names(&self, &Context, &Tracer, &[MetricRow]) -> ();
        fn tenants(&self, &Context, &Tracer, TimeRange) -> Vec<String>;
        fn metric_names_usage_stats(&self, &Context, &Tracer, Option<&TenantToken>, usize, i64, &str) -> StatsResult;
        fn reset_metric_names_usage_stats(&self, &Tracer) -> ();
        fn metadata_records(&self, &Context, &Tracer, Option<&TenantToken>, usize, &[u8]) -> Vec<Arc<metricsmetadata::Row>>;
    }

    fn tag_value_suffixes(
        &self,
        _: &Context,
        _: &Tracer,
        _: u32,
        _: u32,
        _: TimeRange,
        _: &[u8],
        _: &[u8],
        _: u8,
        _: usize,
    ) -> Result<Vec<Vec<u8>>> {
        bail!("unused")
    }
}

#[test]
fn search_v7_cancel() {
    let api = Endless::default();
    let s = start_server(Box::new(api.clone()));
    let c = Client::new(&s);

    let search = || {
        c.write_rpc_name("search_v7", 2);
        c.write_search_query(&new_search_query());
        assert_eq!(c.read_string(), "", "unexpected remote error");

        // Read several blocks, then send a cancel marker and drain the blocks written before
        // the server received it.
        for _ in 0..4 {
            c.read_string();
        }
        c.write_bytes(CANCEL_REQUEST_MARKER.as_bytes());
        while !c.read_string().is_empty() {}
        c.read_empty_trace();

        let (canceled, closed) = *api.state.lock();
        assert!(canceled, "block iterator was expected to be canceled but it wasn't");
        assert!(closed, "block iterator must be closed");
    };

    // Several canceled searches check that the connection is reused.
    search();
    search();
    search();
    search();
    c.close();
    s.must_stop();
}

#[test]
fn unsupported_rpc() {
    let (_api, s, c) = start_fake();
    // The server closes the connection on an unsupported rpcName.
    c.write_rpc_name("unsupported_v1", 1);
    assert!(c.read_exact(&mut [0]).is_err(), "expecting an error when reading from conn closed by server");
    s.must_stop();
}
