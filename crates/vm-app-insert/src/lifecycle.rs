//! `Init` and `Stop` of `main.go`: relabeling, aggregation, the ingestion servers and promscrape.
use std::io::Read;
use std::sync::Arc;

use parking_lot::{Mutex, RwLock};
use vm_protocol::ingestserver::{self, InsertHandler};
use vm_protocol::protoparser::opentelemetry::stream::init_decode_options;
use vm_protocol::protoparser::protoparserutil::{start_unmarshal_workers, stop_unmarshal_workers};
use vm_runtime::fatalf;
use vm_runtime::flagutil::Flag;
use vm_storage::timeserieslimits;

use crate::common::{init_stream_aggr, must_stop_stream_aggr};
use crate::flags::*;
use crate::promscrape::Promscrape;

/// Starts promscrape, which pushes its data to [`crate::prompush::push`].
pub type StartPromscrape = Box<dyn FnOnce() -> Arc<dyn Promscrape>>;

/// The arguments of [`init`].
#[derive(Default)]
pub struct InitOptions {
    pub start_promscrape: Option<StartPromscrape>,
}

type Stopper = Box<dyn FnOnce() + Send>;

static PROMSCRAPE: RwLock<Option<Arc<dyn Promscrape>>> = RwLock::new(None);
static SERVERS: Mutex<Vec<Stopper>> = Mutex::new(Vec::new());

pub(crate) fn promscrape() -> Option<Arc<dyn Promscrape>> {
    PROMSCRAPE.read().clone()
}

fn handler(f: fn(&mut dyn Read) -> anyhow::Result<()>) -> InsertHandler {
    Arc::new(f)
}

/// The listeners have no support for the proxy protocol yet. Reading the header as data would
/// corrupt it, so the flag is refused.
fn check_proxy_protocol(name: &str, enabled: bool) {
    if enabled {
        fatalf!("-{}.useProxyProtocol isn't supported yet", name);
    }
}

fn start_servers() -> Vec<Stopper> {
    let mut servers: Vec<Stopper> = Vec::new();
    let addr = GRAPHITE_LISTEN_ADDR.get();
    if !addr.is_empty() {
        check_proxy_protocol("graphiteListenAddr", *GRAPHITE_USE_PROXY_PROTOCOL.get());
        let s = ingestserver::graphite::must_start(addr, handler(|r| crate::graphite::insert_handler(r)));
        servers.push(Box::new(move || s.must_stop()));
    }
    let addr = INFLUX_LISTEN_ADDR.get();
    if !addr.is_empty() {
        check_proxy_protocol("influxListenAddr", *INFLUX_USE_PROXY_PROTOCOL.get());
        let s = ingestserver::influx::must_start(addr, handler(|r| crate::influx::insert_handler_for_reader(r)));
        servers.push(Box::new(move || s.must_stop()));
    }
    let addr = OPENTSDB_LISTEN_ADDR.get();
    if !addr.is_empty() {
        check_proxy_protocol("opentsdbListenAddr", *OPENTSDB_USE_PROXY_PROTOCOL.get());
        let s = ingestserver::opentsdb::must_start(
            addr,
            handler(|r| crate::opentsdb::insert_handler(r)),
            Arc::new(crate::opentsdbhttp::insert_handler),
        );
        servers.push(Box::new(move || s.must_stop()));
    }
    let addr = OPENTSDB_HTTP_LISTEN_ADDR.get();
    if !addr.is_empty() {
        check_proxy_protocol("opentsdbHTTPListenAddr", *OPENTSDB_HTTP_USE_PROXY_PROTOCOL.get());
        let s = ingestserver::opentsdbhttp::must_start(addr, Arc::new(crate::opentsdbhttp::insert_handler));
        servers.push(Box::new(move || s.must_stop()));
    }
    servers
}

fn limit(flag: &Flag<i64>) -> i64 {
    *flag.get()
}

/// Initializes the insert layer. The storage must be open.
pub fn init(opts: InitOptions) {
    crate::relabel::init();
    init_stream_aggr();
    init_decode_options();
    start_unmarshal_workers();
    *SERVERS.lock() = start_servers();
    if let Some(start) = opts.start_promscrape {
        *PROMSCRAPE.write() = Some(start());
    }
    let max_labels = usize::try_from(limit(&MAX_LABELS_PER_TIMESERIES)).unwrap_or(0);
    timeserieslimits::must_init(max_labels, limit(&MAX_LABEL_NAME_LEN), limit(&MAX_LABEL_VALUE_LEN));
}

/// Stops the insert layer. Call it after the HTTP server has stopped and before the storage.
pub fn stop() {
    let scraper = PROMSCRAPE.write().take();
    if let Some(scraper) = scraper {
        scraper.stop();
    }
    for stop in std::mem::take(&mut *SERVERS.lock()) {
        stop();
    }
    stop_unmarshal_workers();
    must_stop_stream_aggr();
}
