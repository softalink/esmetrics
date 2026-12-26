//! `lib/envtemplate`: `%{ENV_VAR}` placeholders.
use std::collections::HashMap;
use std::sync::LazyLock;

type Vars = HashMap<String, String>;

static ENV_VARS: LazyLock<Vars> = LazyLock::new(|| {
    let envs = std::env::vars_os().map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.to_string_lossy()));
    expand_templates(parse_env_vars(envs))
});

/// Replaces `%{ENV_VAR}` placeholders in `b` with the values of the variables.
pub fn replace_bytes(b: &[u8]) -> Vec<u8> {
    replace_string(&String::from_utf8_lossy(b)).into_bytes()
}

/// Replaces `%{ENV_VAR}` placeholders in `s` with the values of the variables.
pub fn replace_string(s: &str) -> String {
    expand(&ENV_VARS, s)
}

/// The value of the environment variable, with its own placeholders expanded recursively.
pub fn lookup_env(name: &str) -> Option<&'static str> {
    ENV_VARS.get(name).map(String::as_str)
}

fn parse_env_vars(envs: impl IntoIterator<Item = String>) -> Vars {
    envs.into_iter()
        .map(|env| match env.split_once('=') {
            Some((name, value)) => (name.to_owned(), value.to_owned()),
            None => (env, String::new()),
        })
        .collect()
}

fn expand_templates(mut m: Vars) -> Vars {
    for _ in 0..m.len() {
        let expanded: Vars = m.iter().map(|(name, value)| (name.clone(), expand(&m, value))).collect();
        let done = expanded == m;
        m = expanded;
        if done {
            break;
        }
    }
    m
}

/// Unknown and unterminated placeholders are left as is.
fn expand(m: &Vars, s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find("%{") {
        let Some(len) = rest[start + 2..].find('}') else { break };
        let end = start + 2 + len + 1;
        out.push_str(&rest[..start]);
        match m.get(&rest[start + 2..end - 1]) {
            Some(v) => out.push_str(v),
            None => out.push_str(&rest[start..end]),
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vars {
        pairs.iter().map(|&(k, v)| (k.to_owned(), v.to_owned())).collect()
    }

    #[test]
    fn expand_templates() {
        let f = |envs: &[&str], want: &[&str]| {
            let m = super::expand_templates(parse_env_vars(envs.iter().map(|s| (*s).to_owned())));
            let mut result: Vec<String> = m.iter().map(|(k, v)| format!("{k}={v}")).collect();
            result.sort();
            assert_eq!(result, want);
        };
        f(&[], &[]);
        f(&["foo=%{bar}", "bar=x"], &["bar=x", "foo=x"]);
        f(&["a=x%{b}", "b=y%{c}z%{d}", "c=123", "d=qwe"], &["a=xy123zqwe", "b=y123zqwe", "c=123", "d=qwe"]);
        f(&["a=x%{b}y", "b=z%{a}q", "c"], &["a=xzxzxzxz%{a}qyqyqyqy", "b=zxzxzxzx%{b}yqyqyqyq", "c="]);
        f(&["a=%{x.y}", "x.y=test"], &["a=test", "x.y=test"]);
        f(&["a=%{x y}"], &["a=%{x y}"]);
        f(&["a=%{123}"], &["a=%{123}"]);
    }

    // The Go tests replace the global map; the ports use the functions behind the public ones.
    #[test]
    fn lookup_env() {
        let m = vars(&[("foo", "bar")]);
        assert_eq!(m.get("foo").map(String::as_str), Some("bar"));
        assert_eq!(m.get("bar"), None);
        assert_eq!(super::lookup_env("esmetrics_surely_unset"), None);
        assert_eq!(super::lookup_env("PATH").is_some(), std::env::var_os("PATH").is_some());
    }

    #[test]
    fn replace_success() {
        let m = vars(&[("foo", "bar"), ("foo.bar_1", "baz"), ("foo-bar_2", "test")]);
        for (s, want) in [
            ("", ""),
            ("foo", "foo"),
            ("a %{foo}-x", "a bar-x"),
            ("%{foo.bar_1}", "baz"),
            ("qq.%{foo-bar_2}.ww", "qq.test.ww"),
            ("foo %{bar} %{baz} %{foo}", "foo %{bar} %{baz} bar"),
        ] {
            assert_eq!(expand(&m, s), want, "{s:?}");
        }
        assert_eq!(replace_bytes(b"a %{unterminated"), b"a %{unterminated");
    }
}
