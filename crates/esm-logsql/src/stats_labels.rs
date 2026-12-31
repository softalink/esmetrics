//! `GetStatsLabels` of `parser.go`: which fields of the results are labels and which are metrics.
use esm_runtime::gofmt::quote;

use crate::Result;
use crate::pipe::Pipe;
use crate::pipe_stats::RunningStatsPipe;
use crate::prefixfilter::{is_wildcard_filter, match_filter, match_filters, replace};
use crate::query::Query;

/// The fields in the order in which they were added.
#[derive(Default)]
struct Fields {
    labels: Vec<String>,
    metrics: Vec<String>,
}

fn remove(list: &mut Vec<String>, name: &str) {
    list.retain(|f| f != name);
}

impl Fields {
    fn add_label(&mut self, name: &str) {
        if !self.labels.iter().any(|f| f == name) {
            self.labels.push(name.to_owned());
        }
        remove(&mut self.metrics, name);
    }

    fn add_metric(&mut self, name: &str) {
        remove(&mut self.labels, name);
        if !self.metrics.iter().any(|f| f == name) {
            self.metrics.push(name.to_owned());
        }
    }

    fn retain(&mut self, f: impl Fn(&str) -> bool) {
        self.labels.retain(|x| f(x));
        self.metrics.retain(|x| f(x));
    }

    fn copy(&mut self, src: &str, dst: &str) {
        for f in self.labels.clone() {
            if match_filter(src, &f) {
                self.add_label(&replace(src, dst, &f));
            }
        }
        self.move_metrics(src, dst, false);
    }

    fn rename(&mut self, src: &str, dst: &str) {
        for f in std::mem::take(&mut self.labels) {
            self.add_label(&if match_filter(src, &f) { replace(src, dst, &f) } else { f });
        }
        self.move_metrics(src, dst, true);
    }

    fn move_metrics(&mut self, src: &str, dst: &str, drop_src: bool) {
        for f in self.metrics.clone() {
            let is_src = match_filter(src, &f);
            if match_filter(dst, &f) || (is_src && drop_src) {
                remove(&mut self.metrics, &f);
            }
            if is_src {
                self.add_metric(&replace(src, dst, &f));
            }
        }
    }
}

impl Query {
    /// The labels of the results; the other fields are metrics. Fails if it isn't a stats query.
    pub fn get_stats_labels(&self) -> Result<Vec<String>> {
        let Some(idx) = self.pipes.iter().rposition(|p| matches!(p, Pipe::Stats(_))) else {
            return Err(format!("missing `| stats ...` pipe in the query [{self}]"));
        };
        let mut fields = Fields::default();
        if let Pipe::Stats(ps) = &self.pipes[idx] {
            ps.by_fields.iter().for_each(|f| fields.add_label(&f.name));
            for (name, is_row) in ps.results() {
                if is_row { fields.add_label(name) } else { fields.add_metric(name) }
            }
        }
        for p in &self.pipes[idx + 1..] {
            self.apply_pipe(&mut fields, p, &self.pipes[idx])?;
        }
        if fields.metrics.is_empty() {
            return Err(format!("missing metric fields in the results of query [{self}]"));
        }
        Ok(fields.labels)
    }

    fn apply_pipe(&self, fields: &mut Fields, p: &Pipe, stats: &Pipe) -> Result<()> {
        match p {
            Pipe::Filter(_) | Pipe::First(_) | Pipe::Last(_) | Pipe::Sort(_) | Pipe::Limit(_) | Pipe::Offset(_) => {}
            Pipe::RunningStats(t) => {
                if !has_allowed_by_fields(t, &fields.labels) {
                    return Err(format!(
                        "the {} must contain the same list of fields as `stats` pipe in the query [{self}]",
                        quote(&t.to_string())
                    ));
                }
                t.result_names().for_each(|name| fields.add_metric(name));
            }
            Pipe::Math(entries) => entries.iter().for_each(|e| fields.add_metric(&e.result_field)),
            Pipe::Fields(filters) => fields.retain(|f| match_filters(filters, f)),
            Pipe::Delete(filters) => fields.retain(|f| !match_filters(filters, f)),
            Pipe::Copy(pairs) => pairs.iter().for_each(|(src, dst)| fields.copy(src, dst)),
            Pipe::Rename(pairs) => pairs.iter().for_each(|(src, dst)| fields.rename(src, dst)),
            Pipe::Format { result_field, .. } => fields.add_label(result_field),
            Pipe::UnpackJson { fields: names, .. } => {
                if let Some(f) = names.iter().find(|f| is_wildcard_filter(f)) {
                    return Err(format!(
                        "fields(...) at {} cannot contain wildcard filter; got {f}; query [{self}]",
                        quote(&p.to_string())
                    ));
                }
                names.iter().for_each(|f| fields.add_label(f));
            }
            _ => {
                return Err(format!(
                    "the {} pipe cannot be put after {} pipe in the query [{self}]",
                    quote(&p.to_string()),
                    quote(&stats.to_string())
                ));
            }
        }
        Ok(())
    }
}

/// Whether the `by` fields are the labels except `_time`. `total_stats` may use a part of them.
fn has_allowed_by_fields(t: &RunningStatsPipe, labels: &[String]) -> bool {
    let are_known = t.by_fields.iter().all(|f| labels.contains(f));
    are_known && (t.is_total || labels.iter().all(|f| f == "_time" || t.by_fields.contains(f)))
}
