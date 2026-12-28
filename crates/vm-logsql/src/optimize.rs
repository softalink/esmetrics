//! The query optimizations of `parser.go`, which change the printed form and the time range.
use crate::filter::Filter;
use crate::pipe::Pipe;
use crate::query::Query;
use crate::stream_filter::merge_stream_filters;

/// Applies `f` to every filter which consists of others, the inner ones first.
fn rewrite(filter: Filter, f: &dyn Fn(Filter) -> Filter) -> Filter {
    let all = |filters: Vec<Filter>| filters.into_iter().map(|x| rewrite(x, f)).collect();
    let filter = match filter {
        Filter::And(filters) => Filter::And(all(filters)),
        Filter::Or(filters) => Filter::Or(all(filters)),
        Filter::Not(x) => Filter::Not(Box::new(rewrite(*x, f))),
        other => other,
    };
    f(filter)
}

fn flatten(filter: Filter) -> Filter {
    match filter {
        Filter::And(filters) => Filter::And(
            filters
                .into_iter()
                .flat_map(|f| match f {
                    Filter::And(inner) => inner,
                    other => vec![other],
                })
                .collect(),
        ),
        Filter::Or(filters) => Filter::Or(
            filters
                .into_iter()
                .flat_map(|f| match f {
                    Filter::Or(inner) => inner,
                    other => vec![other],
                })
                .collect(),
        ),
        other => other,
    }
}

fn drop_noop_from_and(filter: Filter) -> Filter {
    match filter {
        Filter::And(mut filters) if filters.iter().any(|f| matches!(f, Filter::Noop)) => {
            filters.retain(|f| !matches!(f, Filter::Noop));
            match filters.len() {
                0 => Filter::Noop,
                1 => filters.remove(0),
                _ => Filter::And(filters),
            }
        }
        other => other,
    }
}

fn remove_star_filters(filter: Filter) -> Filter {
    let filter = rewrite(filter, &|f| if f.is_star() { Filter::Noop } else { f });
    let filter = rewrite(filter, &|f| match f {
        Filter::Or(filters) if filters.iter().any(|x| matches!(x, Filter::Noop)) => Filter::Noop,
        other => other,
    });
    rewrite(filter, &drop_noop_from_and)
}

/// Moves the stream filters to the front, merging them if possible.
fn merge_streams(filter: Filter) -> Filter {
    let Filter::And(filters) = filter else { return filter };
    let (mut streams, mut others) = (Vec::new(), Vec::new());
    for f in filters {
        match f {
            Filter::Stream(s) => streams.push(s),
            other => others.push(other),
        }
    }
    let streams = merge_stream_filters(streams).into_iter().map(Filter::Stream);
    Filter::And(streams.chain(others).collect())
}

pub(crate) fn optimize_filter(filter: Filter) -> Filter {
    let filter = rewrite(filter, &|f| if matches!(f, Filter::And(_)) { flatten(f) } else { f });
    let filter = rewrite(filter, &|f| if matches!(f, Filter::Or(_)) { flatten(f) } else { f });
    merge_streams(remove_star_filters(filter))
}

fn merge_and(f1: Filter, f2: Filter) -> Filter {
    match (f1, f2) {
        (Filter::And(mut filters), f2) => {
            filters.push(f2);
            Filter::And(filters)
        }
        (f1, Filter::And(mut filters)) => {
            filters.insert(0, f1);
            Filter::And(filters)
        }
        (f1, f2) => Filter::And(vec![f1, f2]),
    }
}

/// Replaces every pair of neighbours by what `f` returns. If that is one pipe, it is paired with the next one.
fn merge_pairs(pipes: Vec<Pipe>, f: impl Fn(Pipe, Pipe) -> Vec<Pipe>) -> Vec<Pipe> {
    let mut out: Vec<Pipe> = Vec::with_capacity(pipes.len());
    for p in pipes {
        let Some(prev) = out.pop() else {
            out.push(p);
            continue;
        };
        out.extend(f(prev, p));
    }
    out
}

fn optimize_offset_limit_once(mut pipes: Vec<Pipe>) -> Vec<Pipe> {
    // `offset X | limit Y` -> `limit X+Y | offset X`
    for i in 1..pipes.len() {
        if let (Pipe::Offset(x), Pipe::Limit(y)) = (&pipes[i - 1], &pipes[i]) {
            let (x, y) = (*x, *y);
            pipes[i - 1] = Pipe::Limit(y.wrapping_add(x));
            pipes[i] = Pipe::Offset(x);
        }
    }
    let pipes = merge_pairs(pipes, |a, b| match (a, b) {
        (Pipe::Offset(x), Pipe::Offset(y)) => vec![Pipe::Offset(x.wrapping_add(y))],
        (a, b) => vec![a, b],
    });
    let pipes = merge_pairs(pipes, |a, b| match (a, b) {
        (Pipe::Limit(x), Pipe::Limit(y)) => vec![Pipe::Limit(x.min(y))],
        (a, b) => vec![a, b],
    });
    let mut pipes = merge_pairs(pipes, |a, b| match (a, b) {
        (Pipe::Limit(x), Pipe::Offset(y)) if y >= x => vec![Pipe::Limit(0)],
        (a, b) => vec![a, b],
    });
    pipes.retain(|p| !matches!(p, Pipe::Offset(0)));
    let pipes = merge_pairs(pipes, |a, b| match (a, b) {
        (Pipe::Sort(s), Pipe::Offset(x)) if s.limit > 0 && x >= s.limit => vec![Pipe::Limit(0)],
        (Pipe::Sort(mut s), Pipe::Offset(x)) => {
            s.offset = s.offset.wrapping_add(x);
            if s.limit > 0 {
                s.limit -= x;
            }
            vec![Pipe::Sort(s)]
        }
        (a, b) => vec![a, b],
    });
    merge_pairs(pipes, |a, b| match (a, b) {
        (Pipe::Sort(_), Pipe::Limit(0)) => vec![Pipe::Limit(0)],
        (Pipe::Sort(mut s), Pipe::Limit(x)) => {
            if s.limit == 0 || x < s.limit {
                s.limit = x;
            }
            vec![Pipe::Sort(s)]
        }
        (a, b) => vec![a, b],
    })
}

fn optimize_pipes(mut pipes: Vec<Pipe>) -> Vec<Pipe> {
    loop {
        let len = pipes.len();
        pipes = optimize_offset_limit_once(pipes);
        if pipes.len() == len {
            break;
        }
    }
    let pipes = merge_pairs(pipes, |a, b| match (a, b) {
        (Pipe::Uniq(mut u), Pipe::Limit(x)) => {
            if u.limit == 0 || x < u.limit {
                u.limit = x;
            }
            vec![Pipe::Uniq(u)]
        }
        (a, b) => vec![a, b],
    });
    merge_pairs(pipes, |a, b| match (a, b) {
        (Pipe::Filter(a), Pipe::Filter(b)) => vec![Pipe::Filter(merge_and(a, b))],
        (a, b) => vec![a, b],
    })
}

/// `optimizeNoSubqueries`.
pub(crate) fn optimize_query(q: &mut Query) {
    let mut pipes = optimize_pipes(std::mem::take(&mut q.pipes));
    let mut filter = std::mem::replace(&mut q.filter, Filter::Noop);
    if matches!(pipes.first(), Some(Pipe::Filter(_)))
        && let Pipe::Filter(f) = pipes.remove(0)
    {
        filter = merge_and(filter, f);
    }
    q.pipes = pipes;
    q.filter = optimize_filter(filter);
}
