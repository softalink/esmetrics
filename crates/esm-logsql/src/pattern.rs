//! `pattern.go`: `some_text<some_field>other_text...`.
use esm_runtime::gofmt::quote;

use crate::Result;
use crate::prefixfilter::is_wildcard_filter;

struct Step {
    prefix: String,
    field: String,
}

fn step(prefix: &str, field: &str) -> Step {
    // The part in front of a colon holds options.
    let field = field.split_once(':').map_or(field, |(_, name)| name);
    // Unescaping HTML entities can't make a prefix empty, which is all that is checked.
    Step { prefix: prefix.to_owned(), field: field.trim().to_owned() }
}

fn parse_steps(mut s: &str) -> Result<Vec<Step>> {
    let mut steps = Vec::new();
    while !s.is_empty() {
        let Some((prefix, tail)) = s.split_once('<') else {
            steps.push(step(s, ""));
            break;
        };
        let Some((field, tail)) = tail.split_once('>') else { return Err(format!("missing '>' for <{tail}")) };
        steps.push(step(prefix, if field == "_" || field == "*" { "" } else { field }));
        s = tail;
    }
    Ok(steps)
}

/// `parsePattern`: checks the pattern of the `extract` pipe.
pub(crate) fn check_extract_pattern(s: &str) -> Result<()> {
    let steps = parse_steps(s)?;
    for pair in steps.windows(2) {
        if pair[1].prefix.is_empty() {
            return Err(format!("missing delimiter between <{}> and <{}>", pair[0].field, pair[1].field));
        }
    }
    if let Some(x) = steps.iter().find(|x| is_wildcard_filter(&x.field)) {
        return Err(format!("wildcard field {} isn't supported", quote(&x.field)));
    }
    if steps.iter().all(|x| x.field.is_empty()) {
        return Err(format!(
            "pattern {} must contain at least a single named field in the form <field_name>",
            quote(s)
        ));
    }
    Ok(())
}

/// Checks the pattern of the `format` pipe. The outer error is about its syntax.
pub(crate) fn check_format_pattern(s: &str) -> Result<()> {
    let steps = parse_steps(s).map_err(|e| format!("cannot parse 'pattern' {}: {e}", quote(s)))?;
    match steps.iter().find(|x| is_wildcard_filter(&x.field)) {
        Some(x) => Err(format!("'pattern' {} cannot contain wildcard fields like {}", quote(s), quote(&x.field))),
        None => Ok(()),
    }
}
