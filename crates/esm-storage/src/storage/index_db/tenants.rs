//! Search for tenants. It is used only by the cluster version.
use std::collections::HashSet;

use anyhow::{Context, Result};
use esm_runtime::querytracer::Tracer;

use super::filters::Span;
use super::search::{Buffers, PaceLimiter, marshal_common_prefix_for_date};
use super::{IndexDb, IndexSearch};
use crate::storage::partition::CancelCheck;
use crate::storage::quote::quote_bytes;
use crate::storage::time::{GLOBAL_INDEX_DATE, GLOBAL_INDEX_TIME_RANGE, TimeRange};
use crate::tenant::Tenant;

impl IndexDb {
    /// Returns all the tenants with series on the given `tr`.
    pub fn search_tenants(&self, ctx: CancelCheck<'_>, qt: &Tracer, tr: TimeRange) -> Result<HashSet<Tenant>> {
        let qt = Span::new(qt, format_args!("search for tenants on timeRange={tr}"));
        // Go skips a legacy index if the tenant 0:0 has no series there since the start of the time range.
        let Some(tr) = self.clamp_time_range(tr) else {
            qt.printf(format_args!("indexDB doesn't contain data for the given time range: {tr}"));
            return Ok(HashSet::new());
        };
        let dates =
            if tr == GLOBAL_INDEX_TIME_RANGE { (GLOBAL_INDEX_DATE, GLOBAL_INDEX_DATE) } else { tr.date_range() };
        let tenants = self.index_search(Tenant::default()).scan_tenants(ctx, dates)?;
        qt.printf(format_args!("found {} tenants", tenants.len()));
        Ok(tenants)
    }
}

impl IndexSearch<'_> {
    /// Returns the tenants with tag->metricIDs rows for the given inclusive range of dates.
    ///
    /// It seeks once per tenant for the whole range, since the time range of legacy indexes isn't limited. Go seeks
    /// for every date separately.
    fn scan_tenants(&mut self, ctx: CancelCheck<'_>, (min_date, max_date): (u64, u64)) -> Result<HashSet<Tenant>> {
        let Buffers { ts, kb, .. } = &mut *self.b;
        let mut tenants = HashSet::new();
        let mut pace_limiter = PaceLimiter::fast(ctx);
        let mut next = Some(self.tenant);
        while let Some(tenant) = next {
            pace_limiter.check()?;
            kb.clear();
            marshal_common_prefix_for_date(kb, tenant, min_date);
            ts.seek(kb);
            if !ts.next_item().with_context(|| format!("error during search for prefix {}", quote_bytes(kb)))? {
                break;
            }
            let item = ts.item();
            if item.first() != kb.first() {
                // Reached the end of entries with the needed prefix.
                break;
            }
            let (found, tail) = Tenant::split_name(&item[1..])
                .with_context(|| format!("cannot unmarshal the tenant from {}", quote_bytes(item)))?;
            if min_date != GLOBAL_INDEX_DATE {
                let item_date = tail.first_chunk().with_context(|| {
                    format!("cannot unmarshal date from {} bytes; need at least 8 bytes", tail.len())
                })?;
                let item_date = u64::from_be_bytes(*item_date);
                if item_date < min_date {
                    // These are entries of another tenant. Seek for its entries in the range.
                    next = Some(found);
                    continue;
                }
                if item_date > max_date {
                    next = found.next();
                    continue;
                }
            }
            tenants.insert(found);
            next = found.next();
        }
        Ok(tenants)
    }
}
