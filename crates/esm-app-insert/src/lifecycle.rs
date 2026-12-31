//! `Init` and `Stop` of `main.go`.
use std::sync::Arc;

use esm_protocol::protoparser::opentelemetry::stream::init_decode_options;
use esm_protocol::protoparser::protoparserutil::{start_unmarshal_workers, stop_unmarshal_workers};
use esm_runtime::flagutil::Flag;
use esm_storage::timeserieslimits;
use parking_lot::{Mutex, RwLock};

use crate::common::{At, init_stream_aggr, must_stop_stream_aggr};
use crate::flags::*;
use crate::promscrape::Promscrape;
use crate::servers::{self, Stopper};

/// Starts promscrape, which pushes its data to [`crate::prompush::push`].
pub type StartPromscrape = Box<dyn FnOnce() -> Arc<dyn Promscrape>>;

/// The arguments of [`init`].
#[derive(Default)]
pub struct InitOptions {
    pub start_promscrape: Option<StartPromscrape>,
}

static PROMSCRAPE: RwLock<Option<Arc<dyn Promscrape>>> = RwLock::new(None);
static SERVERS: Mutex<Vec<Stopper>> = Mutex::new(Vec::new());

pub(crate) fn promscrape() -> Option<Arc<dyn Promscrape>> {
    PROMSCRAPE.read().clone()
}

fn limit(flag: &Flag<i64>) -> i64 {
    *flag.get()
}

/// Initializes the insert layer. The storage must be open.
pub fn init(opts: InitOptions) {
    crate::relabel_reload::init();
    init_stream_aggr();
    init_decode_options();
    start_unmarshal_workers();
    *SERVERS.lock() = servers::start(At {});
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
