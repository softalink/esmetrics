//! The types of datasources and the headers of groups.
use anyhow::{Context as _, Result, anyhow, bail};
use esm_graphite::graphiteql;
use esm_runtime::gofmt::Quoted;

/// The type of a datasource, which decides the language of the expressions.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Type {
    name: String,
}

impl Type {
    pub fn prometheus() -> Type {
        Type::raw("prometheus")
    }

    pub fn graphite() -> Type {
        Type::raw("graphite")
    }

    pub fn vlogs() -> Type {
        Type::raw("vlogs")
    }

    /// Any name, without a check.
    pub fn raw(name: &str) -> Type {
        Type { name: name.to_owned() }
    }

    /// The name, which is empty if none was set.
    pub fn name(&self) -> &str {
        &self.name
    }

    pub(super) fn parse(name: &str) -> Result<Type> {
        if !supported_type(name) {
            bail!("unknown datasource type={}, want prometheus, graphite or vlogs", Quoted(name));
        }
        Ok(Type::raw(name))
    }

    /// Parses the expression in the language of the datasource.
    pub fn validate_expr(&self, expr: &str) -> Result<()> {
        let shown = Quoted(expr);
        match self.to_string().as_str() {
            "graphite" => {
                graphiteql::parse(expr).with_context(|| format!("bad GraphiteQL expr: {shown}, err"))?;
            }
            "prometheus" => {
                metricsql::parse(expr).with_context(|| format!("bad MetricsQL expr: {shown}, err"))?;
            }
            "vlogs" => {
                let q = esm_logsql::parse_stats_query(expr, 0)
                    .map_err(|e| anyhow!("bad LogsQL expr: {shown}, err: {e}"))?;
                let labels = q
                    .get_stats_labels()
                    .map_err(|e| anyhow!("cannot obtain labels from LogsQL expr: {shown}, err: {e}"))?;
                if labels.iter().any(|l| l == "_time") {
                    bail!(
                        "bad LogsQL expr: {shown}, err: cannot contain time buckets stats pipe `stats by (_time:step)`"
                    );
                }
            }
            _ => bail!("unknown datasource type={}", Quoted(&self.name)),
        }
        Ok(())
    }
}

/// The name, with the default one instead of an empty name.
impl std::fmt::Display for Type {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.name.is_empty() { "prometheus" } else { &self.name })
    }
}

pub fn supported_type(name: &str) -> bool {
    matches!(name, "graphite" | "prometheus" | "vlogs")
}

/// An HTTP header.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Header {
    pub key: String,
    pub value: String,
}

/// Hides the value, which may be a credential.
impl std::fmt::Debug for Header {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: <secret>", self.key)
    }
}

impl Header {
    /// Parses `key: value`.
    pub(super) fn parse(s: &str) -> Result<Header> {
        if s.is_empty() {
            return Ok(Header::default());
        }
        // The header isn't shown, as it may hold a credential.
        let (key, value) =
            s.split_once(':').ok_or_else(|| anyhow!("missing ':' in header; expecting \"key: value\" format"))?;
        Ok(Header { key: key.trim().to_owned(), value: value.trim().to_owned() })
    }
}
