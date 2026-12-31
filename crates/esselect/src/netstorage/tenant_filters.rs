//! `tenant_filters.go`: the filters by the pseudo labels of tenants in multi-tenant queries.
use std::borrow::Cow;

use anyhow::{Context, Result};
use esm_promql::storage::TagFilter;
use esm_protocol::prompb::Label;
use esm_protocol::promrelabel::IfExpression;
use esm_storage::storage::{SearchQuery, SearchTagFilter, TenantToken};
use metricsql::{LabelFilter, MetricExpr};

pub(super) const ACCOUNT_ID_LABEL: &str = "vm_account_id";
pub(super) const PROJECT_ID_LABEL: &str = "vm_project_id";

/// A filter of a request or of a [`SearchQuery`].
pub(super) trait Filter: Clone {
    fn to_label_filter(&self) -> LabelFilter;
    fn key(&self) -> &[u8];
}

macro_rules! impl_filter {
    ($ty:ident) => {
        impl Filter for $ty {
            fn to_label_filter(&self) -> LabelFilter {
                LabelFilter {
                    label: self.key.clone(),
                    value: self.value.clone(),
                    is_negative: self.is_negative,
                    is_regexp: self.is_regexp,
                }
            }

            fn key(&self) -> &[u8] {
                &self.key
            }
        }
    };
}
impl_filter!(TagFilter);
impl_filter!(SearchTagFilter);

/// Whether the label is used for tenancy.
pub(super) fn is_tenancy_label(name: &[u8]) -> bool {
    name == ACCOUNT_ID_LABEL.as_bytes() || name == PROJECT_ID_LABEL.as_bytes()
}

/// Returns the filters by tenant and the other ones, without empty sets. As in Go, the relation between both is lost if there are
/// several sets.
fn split_filters_by_type<F: Filter>(filterss: &[Vec<F>]) -> (Vec<Vec<LabelFilter>>, Vec<Vec<F>>) {
    let mut tenant_filterss = Vec::new();
    let mut other_filterss = Vec::new();
    for filters in filterss {
        let (tenant, other): (Vec<F>, Vec<F>) = filters.iter().cloned().partition(|f| is_tenancy_label(f.key()));
        if !tenant.is_empty() {
            tenant_filterss.push(tenant.iter().map(F::to_label_filter).collect());
        }
        if !other.is_empty() {
            other_filterss.push(other);
        }
    }
    (tenant_filterss, other_filterss)
}

/// Returns the tenants matching the filters.
fn apply_filters_to_tenants(tenants: Vec<TenantToken>, filterss: Vec<Vec<LabelFilter>>) -> Result<Vec<TenantToken>> {
    if filterss.is_empty() {
        return Ok(tenants);
    }
    let mut me = MetricExpr::default();
    me.label_filterss = filterss;
    let matcher = IfExpression::from_metric_expr(&me).context("cannot parse if expression from filters")?;
    let label = |name: &str, id: u32| Label {
        name: name.as_bytes().to_vec().into(),
        value: id.to_string().into_bytes().into(),
    };
    let is_matching = |t: &TenantToken| {
        matcher.matches(&[label(ACCOUNT_ID_LABEL, t.account_id), label(PROJECT_ID_LABEL, t.project_id)])
    };
    Ok(tenants.into_iter().filter(is_matching).collect())
}

/// Applies the filters by tenant to `tenants`, and returns the other filters too.
pub(super) fn select_tenants<F: Filter>(
    tenants: Vec<TenantToken>,
    filterss: &[Vec<F>],
) -> Result<(Vec<TenantToken>, Vec<Vec<F>>)> {
    let (tenant_filterss, other_filterss) = split_filters_by_type(filterss);
    let tenants = apply_filters_to_tenants(tenants, tenant_filterss).context("cannot apply filters to tenants")?;
    Ok((tenants, other_filterss))
}

/// `populateSqTenantTokensIfNeeded`: applies the filters by tenant of a multi-tenant query to its tenants.
pub(super) fn resolve_tenants(sq: &SearchQuery) -> Cow<'_, SearchQuery> {
    if !sq.is_multi_tenant || sq.tag_filterss.is_empty() {
        return Cow::Borrowed(sq);
    }
    // As in Go, a broken filter matches no tenants.
    let (tenant_tokens, tag_filterss) = select_tenants(sq.tenant_tokens.clone(), &sq.tag_filterss).unwrap_or_default();
    Cow::Owned(SearchQuery { tenant_tokens, tag_filterss, ..sq.clone() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(ids: &[(u32, u32)]) -> Vec<TenantToken> {
        ids.iter().map(|&(account_id, project_id)| TenantToken { account_id, project_id }).collect()
    }

    fn tf(key: &str, value: &str, is_negative: bool, is_regexp: bool) -> SearchTagFilter {
        SearchTagFilter { key: key.into(), value: value.into(), is_negative, is_regexp }
    }

    #[test]
    fn apply_filters_to_tenants() {
        let f = |filterss: &[Vec<SearchTagFilter>], tenants: &[(u32, u32)], expected: &[(u32, u32)]| {
            let filterss = filterss.iter().map(|fs| fs.iter().map(Filter::to_label_filter).collect()).collect();
            let result = super::apply_filters_to_tenants(tokens(tenants), filterss).unwrap();
            assert_eq!(result, tokens(expected));
        };
        f(&[], &[(1, 1), (1, 0)], &[(1, 1), (1, 0)]);

        f(&[vec![tf("vm_account_id", "1", false, false)]], &[(1, 1), (1, 0)], &[(1, 1), (1, 0)]);
        f(
            &[vec![tf("vm_account_id", "1", false, false), tf("vm_project_id", "0", false, false)]],
            &[(1, 1), (1, 0)],
            &[(1, 0)],
        );

        f(
            &[vec![tf("vm_account_id", "1[0-9]+", false, true)]],
            &[(1, 1), (12323, 0), (12323, 3), (345, 0)],
            &[(12323, 0), (12323, 3)],
        );

        f(
            &[vec![tf("vm_account_id", "1", false, false), tf("vm_project_id", "0", true, false)]],
            &[(1, 1), (1, 0)],
            &[(1, 1)],
        );

        f(
            &[vec![tf(
                "vm_account_id",
                "100|101|102|103|104|105|106|107|108|109|110|111|112|113|114|115|116",
                false,
                true,
            )]],
            &[(100, 0), (108, 0), (116, 0), (1239, 0), (200, 0)],
            &[(100, 0), (108, 0), (116, 0)],
        );
    }

    #[test]
    fn is_tenancy_label() {
        let f =
            |label: &str, expected: bool| assert_eq!(super::is_tenancy_label(label.as_bytes()), expected, "{label}");
        f("vm_account_id", true);
        f("vm_project_id", true);

        // Test that the label is case-insensitive
        f("VM_account_id", false);
        f("VM_project_id", false);

        // non-tenancy labels
        f("job", false);
        f("instance", false);
    }

    #[test]
    fn resolves_tenants_of_multi_tenant_queries() {
        let filterss = vec![vec![tf("vm_account_id", "1", false, false), tf("a", "b", false, false)]];
        let sq = SearchQuery::new_multi_tenant(tokens(&[(1, 2), (2, 2)]), 0, 1, filterss.clone(), 0);
        let got = resolve_tenants(&sq);
        assert_eq!(got.tenant_tokens, tokens(&[(1, 2)]));
        assert_eq!(got.tag_filterss, [[tf("a", "b", false, false)]]);
        // The label isn't special for the query of a tenant.
        let sq = SearchQuery::new(TenantToken { account_id: 5, project_id: 6 }.into(), 0, 1, filterss, 0);
        assert_eq!(*resolve_tenants(&sq), sq);
    }
}
