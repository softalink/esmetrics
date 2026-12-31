//! `ProcessSearchQuery`: receiving the blocks of the matching series from all the storage nodes.
use std::sync::Arc;

use anyhow::{Context, Result};
use esm_promql::searchutil::Deadline;
use esm_runtime::counter;
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::SearchQuery;
use esm_storage::storage::time::TimeRange;
use parking_lot::Mutex;

use super::calls::BlockHandler;
use super::context::RequestContext;
use super::found_series::FoundSeries;
use super::node::StorageNode;
use super::nodes::StorageNodes;
use super::shard::{BlockAddr, BlocksFile, SampleCounters, Shard, merge_shards};
use super::tenant_filters::resolve_tenants;

counter!(pub(super) PARTIAL_SEARCH_RESULTS, r#"vm_partial_results_total{action="search", name="vmselect"}"#);

/// The result of a search.
pub struct Results {
    pub(super) tr: TimeRange,
    pub(super) found: FoundSeries,
    pub(super) blocks: Vec<BlockAddr>,
    pub(super) files: Vec<BlocksFile>,
    pub(super) deadline: Deadline,
    /// Whether the tenant of a series is converted to labels.
    pub(super) is_multi_tenant: bool,
}

/// `execSearchQueryRequest`: runs the search on the node for every tenant.
///
/// `start` is called before the search of a tenant, but not before it is repeated.
pub(super) fn search_tenants<H: BlockHandler>(
    ctx: &RequestContext,
    qt: &Tracer,
    node: &StorageNode,
    sq: &SearchQuery,
    handler: &mut H,
    start: impl Fn(&mut H),
) -> Result<()> {
    let mut data = Vec::new();
    for tt in &sq.tenant_tokens {
        data.clear();
        tt.marshal(&mut data);
        sq.marshal_without_tenant(&mut data);
        start(handler);
        let qt = if sq.is_multi_tenant { qt.new_child(format_args!("query for tenant: {tt}")) } else { qt.clone() };
        let result = node.search.count(|| node.search(ctx, &qt, &data, handler));
        if sq.is_multi_tenant {
            qt.done();
        }
        result.with_context(|| format!("cannot perform search on vmstorage {}", node.addr()))?;
    }
    Ok(())
}

impl StorageNodes {
    /// Searches for the series matching `sq`. The second result tells whether the response is partial.
    ///
    /// Series with the label `merge_label`, unless it is empty, are updates of the series without it.
    pub(super) fn process_search_query(
        &self,
        qt: &Tracer,
        deny_partial_response: bool,
        sq: &SearchQuery,
        deadline: &Deadline,
        merge_label: &str,
    ) -> Result<(Results, bool)> {
        let qt = qt.new_child(format_args!("fetch matching series: {sq}"));
        let result = self.fetch_series(&qt, deny_partial_response, sq, deadline, merge_label);
        qt.done();
        result
    }

    fn fetch_series(
        &self,
        qt: &Tracer,
        deny_partial_response: bool,
        sq: &SearchQuery,
        deadline: &Deadline,
        merge_label: &str,
    ) -> Result<(Results, bool)> {
        let ctx = RequestContext::from(deadline);
        ctx.check_before("starting the query processing")?;
        let sq = Arc::new(resolve_tenants(sq).into_owned());
        let counters = Arc::new(SampleCounters::new(self.nodes.len()));
        // The nodes leave their blocks here, also after an error, since a part of the data is better than none for partial responses.
        let shards: Arc<Mutex<Vec<Option<Shard>>>> = Arc::new(Mutex::new(self.nodes.iter().map(|_| None).collect()));
        let request = {
            let (sq, shards, merge_label) = (Arc::clone(&sq), Arc::clone(&shards), merge_label.to_owned());
            self.request(&ctx, qt, move |ctx, qt, i, node| {
                let mut shard = Shard::new(i, Arc::clone(&counters), &merge_label);
                let result = search_tenants(ctx, qt, node, &sq, &mut shard, Shard::start_request);
                if let Some(slot) = shards.lock().get_mut(i) {
                    *slot = Some(shard);
                }
                result
            })
        };
        let is_partial = request
            .collect(deny_partial_response, &PARTIAL_SEARCH_RESULTS, |()| {})
            .context("cannot fetch query results from vmstorage nodes")
            .context("error occured during search")?;
        // The blocks of slower nodes are dropped, since the vector is empty after this.
        let mut shards: Vec<Shard> = std::mem::take(&mut *shards.lock()).into_iter().flatten().collect();
        let mut bytes = 0;
        for shard in &mut shards {
            shard.file.finalize().context("cannot finalize temporary blocks files")?;
            bytes += shard.file.len();
        }
        let (found, blocks, files) = merge_shards(shards);
        qt.printf(format_args!(
            "fetch unique series={}, blocks={}, samples={}, bytes={bytes}",
            found.len(),
            found.blocks,
            found.samples
        ));
        let (tr, is_multi_tenant) = (sq.time_range(), sq.is_multi_tenant);
        Ok((Results { tr, found, blocks, files, deadline: deadline.clone(), is_multi_tenant }, is_partial))
    }
}
