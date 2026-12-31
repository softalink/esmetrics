//! Emitting [`Yaml`] trees in the shape of `gopkg.in/yaml.v2`, and masking the secrets in them.
//!
//! The trees come from `esm_http::promauth::yaml`, where [`Yaml::Real`] is the source text of
//! a plain scalar and [`Yaml::String`] is a string which must stay one.
use std::fmt::Write;

use yaml_rust2::Yaml;
use yaml_rust2::yaml::Hash;

use crate::redact::{is_secret_name, redact_label_value, redact_param_value, redact_url};

pub(crate) const SECRET: &str = "<secret>";

pub(crate) fn text(s: impl Into<String>) -> Yaml {
    Yaml::String(s.into())
}

/// A scalar which needs no quoting, such as a number or a boolean.
pub(crate) fn plain(s: impl ToString) -> Yaml {
    Yaml::Real(s.to_string())
}

pub(crate) fn put(h: &mut Hash, key: &str, value: Yaml) {
    h.insert(text(key), value);
}

/// Whether yaml.v2 would read the plain scalar `s` as something other than a string.
fn resolves_to_non_string(s: &str) -> bool {
    const WORDS: [&str; 34] = [
        "~", "null", "Null", "NULL", "y", "Y", "yes", "Yes", "YES", "true", "True", "TRUE", "on", "On", "ON", "n", "N",
        "no", "No", "NO", "false", "False", "FALSE", "off", "Off", "OFF", ".nan", ".NaN", ".NAN", ".inf", ".Inf",
        ".INF", "-.inf", "+.inf",
    ];
    if s.is_empty() || WORDS.contains(&s) || matches!(s, "-.Inf" | "-.INF" | "+.Inf" | "+.INF" | "<<") {
        return true;
    }
    if !s.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.')) {
        return false;
    }
    let p = s.replace('_', "");
    let digits = p.trim_start_matches(['+', '-']);
    let radix = |prefix: &str, radix: u32| {
        digits.strip_prefix(prefix).is_some_and(|d| !d.is_empty() && d.chars().all(|c| c.is_digit(radix)))
    };
    let number = p.parse::<f64>().is_ok() && digits.starts_with(|c: char| c.is_ascii_digit() || c == '.');
    // Timestamps and the base 60 floats of YAML 1.1.
    let date = s.len() >= 8
        && s.as_bytes()[..4].iter().all(u8::is_ascii_digit)
        && s.as_bytes()[4] == b'-'
        && s.chars().all(|c| c.is_ascii_digit() || " -:.TtZz+".contains(c));
    number || date || is_base60_float(s) || radix("0x", 16) || radix("0o", 8) || radix("0b", 2)
}

/// yaml.v2's `^[-+]?[0-9][0-9_]*(?::[0-5]?[0-9])+(?:\.[0-9_]*)?$`.
fn is_base60_float(s: &str) -> bool {
    let digits_or_underscore = |c: char| c.is_ascii_digit() || c == '_';
    let s = s.strip_prefix(['+', '-']).unwrap_or(s);
    if !s.starts_with(|c: char| c.is_ascii_digit()) {
        return false;
    }
    let (s, fraction) = s.split_once('.').unwrap_or((s, ""));
    let mut parts = s.split(':');
    let whole = parts.next().is_some_and(|p| p.chars().all(digits_or_underscore));
    let sixtieth = |p: &str| matches!(p.as_bytes(), [b'0'..=b'9'] | [b'0'..=b'5', b'0'..=b'9']);
    whole && s.contains(':') && parts.all(sixtieth) && fraction.chars().all(digits_or_underscore)
}

fn needs_quotes(s: &str, flow: bool) -> bool {
    let mut chars = s.chars();
    let first = chars.next();
    let second = chars.next();
    let indicator = match first {
        Some('#' | ',' | '[' | ']' | '{' | '}' | '&' | '*' | '!' | '|' | '>' | '\'' | '"' | '%' | '@' | '`') => true,
        Some('?' | ':' | '-') => second.is_none_or(|c| c == ' ') || (flow && first != Some('-')),
        _ => false,
    };
    indicator
        || s.starts_with(' ')
        || s.ends_with(' ')
        || s.ends_with(':')
        || s.contains(": ")
        || s.contains(" #")
        || s.starts_with("---")
        || s.starts_with("...")
        || (flow && s.contains([',', '[', ']', '{', '}', '?', ':']))
}

fn double_quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\x{:02X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn string_scalar(s: &str, indent: usize, flow: bool) -> String {
    if s.chars().any(|c| c.is_control() && c != '\n' && c != '\t') || resolves_to_non_string(s) {
        return double_quoted(s);
    }
    if s.contains('\n') {
        if flow || s.starts_with([' ', '\n']) {
            return double_quoted(s);
        }
        let chomp = match () {
            () if !s.ends_with('\n') => "-",
            () if s.ends_with("\n\n") => "+",
            () => "",
        };
        let mut out = format!("|{chomp}");
        for line in s.strip_suffix('\n').unwrap_or(s).split('\n') {
            out.push('\n');
            if !line.is_empty() {
                out.push_str(&" ".repeat(indent + 2));
                out.push_str(line);
            }
        }
        return out;
    }
    if s.contains('\t') {
        return double_quoted(s);
    }
    if needs_quotes(s, flow) {
        return format!("'{}'", s.replace('\'', "''"));
    }
    s.to_owned()
}

fn scalar(v: &Yaml, indent: usize, flow: bool) -> String {
    match v {
        Yaml::String(s) => string_scalar(s, indent, flow),
        Yaml::Real(s) if s.contains('\n') => string_scalar(s, indent, flow),
        Yaml::Real(s) => s.clone(),
        Yaml::Integer(n) => n.to_string(),
        Yaml::Boolean(b) => b.to_string(),
        Yaml::Hash(_) => "{}".to_owned(),
        Yaml::Array(_) => "[]".to_owned(),
        _ => "null".to_owned(),
    }
}

fn is_block(v: &Yaml) -> bool {
    match v {
        Yaml::Hash(h) => !h.is_empty(),
        Yaml::Array(a) => !a.is_empty(),
        _ => false,
    }
}

fn emit_block(out: &mut String, v: &Yaml, indent: usize, mut inline: bool) {
    let pad = |out: &mut String, inline: &mut bool| {
        if !std::mem::take(inline) {
            out.push_str(&" ".repeat(indent));
        }
    };
    match v {
        Yaml::Hash(h) => {
            for (k, v) in h {
                pad(out, &mut inline);
                out.push_str(&scalar(k, indent, false));
                out.push(':');
                // Go declares `source_labels` with the `flow` tag.
                let is_source_labels = matches!(k, Yaml::String(k) | Yaml::Real(k) if k == "source_labels");
                let flow = is_source_labels && matches!(v, Yaml::Array(_));
                if flow {
                    let items: Vec<String> =
                        v.as_vec().into_iter().flatten().map(|v| scalar(v, indent, true)).collect();
                    let _ = writeln!(out, " [{}]", items.join(", "));
                } else if is_block(v) {
                    out.push('\n');
                    let child = if matches!(v, Yaml::Array(_)) { indent } else { indent + 2 };
                    emit_block(out, v, child, false);
                } else {
                    out.push(' ');
                    out.push_str(&scalar(v, indent, false));
                    out.push('\n');
                }
            }
        }
        Yaml::Array(items) => {
            for item in items {
                pad(out, &mut inline);
                out.push_str("- ");
                if is_block(item) {
                    emit_block(out, item, indent + 2, true);
                } else {
                    out.push_str(&scalar(item, indent, false));
                    out.push('\n');
                }
            }
        }
        v => {
            pad(out, &mut inline);
            out.push_str(&scalar(v, indent, false));
            out.push('\n');
        }
    }
}

/// The document of `v`, ending with a newline.
pub(crate) fn emit(v: &Yaml) -> String {
    if !is_block(v) {
        return format!("{}\n", scalar(v, 0, false));
    }
    let mut out = String::new();
    emit_block(&mut out, v, 0, false);
    out
}

/// Header names whose values are credentials, besides those which [`is_secret_name`] or
/// their last word tell.
const SECRET_HEADERS: [&str; 9] = [
    "authorization",
    "proxy-authorization",
    "cookie",
    "x-api-key",
    "x-auth-token",
    "api-key",
    "x-vault-token",
    "x-consul-token",
    "x-amz-security-token",
];

fn is_secret_header(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    let last_word = name.rsplit(['-', '_']).next().unwrap_or_default();
    SECRET_HEADERS.contains(&name.as_str())
        || is_secret_name(&name)
        || matches!(
            last_word,
            "apikey"
                | "authorization"
                | "cookie"
                | "credential"
                | "credentials"
                | "key"
                | "passwd"
                | "password"
                | "secret"
                | "token"
        )
}

fn mask_header(v: &Yaml) -> Yaml {
    let Some(s) = v.as_str() else { return v.clone() };
    match s.split_once(':') {
        Some((name, _)) if is_secret_header(name) => text(format!("{name}: {SECRET}")),
        // Such as `Referer`.
        Some(_) if s.contains("://") => text(crate::redact::redact_text(s)),
        Some(_) => v.clone(),
        // Not a `name: value` header, so it can't be told what it holds.
        None => text(SECRET),
    }
}

/// Fields of the discovery configs which hold credentials.
const SECRET_FIELDS: [&str; 11] = [
    "application_credential_secret",
    "password",
    "credentials",
    "bearer_token",
    "client_secret",
    "token",
    "secret_key",
    "access_key",
    "application_secret",
    "application_key",
    "consumer_key",
];

/// Masks what `esm_http` leaves in the marshaled form: inline TLS keys, credential headers
/// and parameters, userinfo in URLs.
pub(crate) fn mask_secrets(v: &mut Yaml, parent: &str) {
    match v {
        Yaml::Hash(h) => {
            if parent.ends_with("relabel_configs") {
                mask_replacement(h);
            }
            let keys: Vec<Yaml> = h.keys().cloned().collect();
            for k in keys {
                let name = scalar(&k, 0, false);
                let Some(value) = h.get_mut(&k) else { continue };
                if matches!(parent, "labels" | "external_labels")
                    && let Yaml::String(s) | Yaml::Real(s) = value
                {
                    *s = redact_label_value(&name, s).into_owned();
                    continue;
                }
                let in_tls = parent.ends_with("tls_config") && name == "key";
                let in_params = matches!(parent, "params" | "endpoint_params") && is_secret_name(&name);
                let is_field = SECRET_FIELDS.contains(&name.as_str()) && !parent.ends_with("labels");
                if !value.is_null() && (in_tls || in_params || is_field) {
                    *value = match value {
                        Yaml::Array(_) => Yaml::Array(vec![text(SECRET)]),
                        _ => text(SECRET),
                    };
                    continue;
                }
                if matches!(parent, "params" | "endpoint_params") {
                    mask_param_values(value);
                }
                mask_secrets(value, &name);
            }
        }
        Yaml::Array(items) => {
            for item in items {
                match parent {
                    "headers" | "proxy_headers" => *item = mask_header(item),
                    "targets" => mask_secrets(item, "url"),
                    _ => mask_secrets(item, parent),
                }
            }
        }
        Yaml::String(s) | Yaml::Real(s)
            if parent.ends_with("_url")
                || matches!(
                    parent,
                    "url"
                        | "server"
                        | "api_server"
                        | "endpoint"
                        | "sts_endpoint"
                        | "api_endpoint"
                        | "identity_endpoint"
                        | "kubeconfig_file"
                        | "host"
                        | "files"
                        | "scrape_config_files"
                        | "metrics_path"
                ) =>
        {
            *s = redact_url(s).into_owned();
        }
        _ => {}
    }
}

/// Masks the credentials of URLs in the values of a query parameter.
fn mask_param_values(v: &mut Yaml) {
    match v {
        Yaml::Array(items) => items.iter_mut().for_each(mask_param_values),
        Yaml::String(s) | Yaml::Real(s) => *s = redact_param_value(s).into_owned(),
        _ => {}
    }
}

/// The YAML of relabeling rules as it may be shown: a rule may set a credential. The text is
/// kept as it is unless it has one.
pub(crate) fn mask_relabel_text(rules: String) -> String {
    let Ok(parsed) = esm_http::promauth::yaml::parse(&rules) else { return rules };
    let mut masked = parsed.clone();
    mask_secrets(&mut masked, "relabel_configs");
    if masked == parsed { rules } else { emit(&masked) }
}

/// Masks the `replacement` of a relabeling rule as the value of the label it sets.
fn mask_replacement(rule: &mut Hash) {
    // Parsed rules hold plain scalars as `Real`, quoted ones as `String`.
    let get = |key: &str| match rule.get(&text(key)).or_else(|| rule.get(&plain(key)))? {
        Yaml::String(s) | Yaml::Real(s) => Some(s.clone()),
        _ => None,
    };
    let (Some(target), Some(value)) = (get("target_label"), get("replacement")) else { return };
    let shown = redact_label_value(&target, &value);
    if shown == value {
        return;
    }
    let shown = text(shown.into_owned());
    for key in [text("replacement"), plain("replacement")] {
        if let Some(v) = rule.get_mut(&key) {
            *v = shown.clone();
        }
    }
}
