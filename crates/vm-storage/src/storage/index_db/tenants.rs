//! Search for tenants. It is used only by the cluster version.
use std::collections::HashSet;

use anyhow::{Context, Result};
use vm_runtime::querytracer::Tracer;

use super::filters::Span;
use super::per_day::search_per_day;
use super::search::{Buffers, PaceLimiter, marshal_common_prefix_for_date};
use super::{IndexDb, IndexSearch};
use crate::storage::partition::CancelCheck;
use crate::storage::quote::quote_bytes;
use crate::storage::time::{GLOBAL_INDEX_DATE, GLOBAL_INDEX_TIME_RANGE, TimeRange, date_to_string};
use crate::tenant::Tenant;

impl IndexDb {
    /// Returns all the tenants with series on the given `tr`.
    pub fn search_tenants(&self, ctx: CancelCheck<'_>, qt: &Tracer, tr: TimeRange) -> Result<HashSet<Tenant>> {
        let qt = Span::new(qt, format_args!("search for tenants on timeRange={tr}"));
        // As in Go, a legacy index is skipped if the tenant 0:0 has no series there since the start of the time range.
        let Some(tr) = self.adjust_time_range(&qt, Tenant::default(), tr) else { return Ok(HashSet::new()) };
        let tenants = if tr == GLOBAL_INDEX_TIME_RANGE {
            let _qt = Span::new(&qt, format_args!("search for tenants in global index"));
            self.index_search(Tenant::default()).scan_tenants(ctx, GLOBAL_INDEX_DATE)?
        } else {
            let qt = Span::new(&qt, format_args!("parallel search for tenants on timeRange={tr}"));
            search_per_day(ctx, tr.date_range(), |date| {
                let _qt = Span::new(&qt, format_args!("search for tenants on date={}", date_to_string(date)));
                self.index_search(Tenant::default()).scan_tenants(ctx, date)
            })?
            .into_iter()
            .flatten()
            .collect()
        };
        qt.printf(format_args!("found {} tenants", tenants.len()));
        Ok(tenants)
    }
}

impl IndexSearch<'_> {
    /// Returns the tenants with tag->metricIDs rows for the given date. It seeks once or twice per tenant.
    fn scan_tenants(&mut self, ctx: CancelCheck<'_>, date: u64) -> Result<HashSet<Tenant>> {
        let Buffers { ts, kb, .. } = &mut *self.b;
        let mut tenants = HashSet::new();
        let mut pace_limiter = PaceLimiter::fast(ctx);
        let mut next = Some(self.tenant);
        while let Some(tenant) = next {
            pace_limiter.check()?;
            kb.clear();
            marshal_common_prefix_for_date(kb, tenant, date);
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
            let item_date = if date == GLOBAL_INDEX_DATE {
                date
            } else {
                let item_date = tail.first_chunk().with_context(|| {
                    format!("cannot unmarshal date from {} bytes; need at least 8 bytes", tail.len())
                })?;
                u64::from_be_bytes(*item_date)
            };
            if item_date < date {
                // Seek for the given date of the found tenant.
                next = Some(found);
                continue;
            }
            if item_date == date {
                tenants.insert(found);
            }
            next = found.next();
        }
        Ok(tenants)
    }
}
