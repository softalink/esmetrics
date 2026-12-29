//! `lib/envtemplate`: `%{ENV_VAR}` placeholders.
use std::collections::HashMap;
use std::ffi::OsString;
use std::sync::LazyLock;

/// Names and values are bytes, as they need not be valid UTF-8.
type Vars = HashMap<Vec<u8>, Vec<u8>>;

static ENV_VARS: LazyLock<Vars> = LazyLock::new(|| {
    let envs = std::env::vars_os().map(|(k, v)| [into_bytes(k), into_bytes(v)].join(&b'='));
    expand_templates(parse_env_vars(envs))
});

#[cfg(unix)]
fn into_bytes(s: OsString) -> Vec<u8> {
    std::os::unix::ffi::OsStringExt::into_vec(s)
}

/// The system has UTF-16 strings. Like Go, this replaces the unpaired surrogates in them.
#[cfg(windows)]
fn into_bytes(s: OsString) -> Vec<u8> {
    s.to_string_lossy().into_owned().into_bytes()
}

/// The variables with names and values as strings, for [`lookup_env`].
static ENV_STRINGS: LazyLock<HashMap<String, String>> =
    LazyLock::new(|| ENV_VARS.iter().map(|(k, v)| (lossy(k), lossy(v))).collect());

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// Replaces `%{ENV_VAR}` placeholders in `b` with the values of the variables.
pub fn replace_bytes(b: &[u8]) -> Vec<u8> {
    expand(&ENV_VARS, b)
}

/// Replaces `%{ENV_VAR}` placeholders in `s` with the values of the variables.
pub fn replace_string(s: &str) -> String {
    // Only a value which isn't valid UTF-8 can make the result lossy.
    lossy(&expand(&ENV_VARS, s.as_bytes()))
}

/// The value of the environment variable, with its own placeholders expanded recursively.
pub fn lookup_env(name: &str) -> Option<&'static str> {
    ENV_STRINGS.get(name).map(String::as_str)
}

fn parse_env_vars(envs: impl IntoIterator<Item = impl Into<Vec<u8>>>) -> Vars {
    envs.into_iter()
        .map(|env| {
            let mut name: Vec<u8> = env.into();
            let value = match name.iter().position(|&c| c == b'=') {
                Some(n) => name.split_off(n).split_off(1),
                None => Vec::new(),
            };
            (name, value)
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
fn expand(m: &Vars, s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.windows(2).position(|w| w == b"%{") {
        let Some(len) = rest[start + 2..].iter().position(|&c| c == b'}') else { break };
        let end = start + 2 + len + 1;
        out.extend_from_slice(&rest[..start]);
        match m.get(&rest[start + 2..end - 1]) {
            Some(v) => out.extend_from_slice(v),
            None => out.extend_from_slice(&rest[start..end]),
        }
        rest = &rest[end..];
    }
    out.extend_from_slice(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vars {
        pairs.iter().map(|&(k, v)| (k.into(), v.into())).collect()
    }

    #[test]
    fn expand_templates() {
        let f = |envs: &[&str], want: &[&str]| {
            let m = super::expand_templates(parse_env_vars(envs.iter().map(|s| (*s).to_owned())));
            let mut result: Vec<String> = m.iter().map(|(k, v)| format!("{}={}", lossy(k), lossy(v))).collect();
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

    /// The Go test replaces the global map. Here the variables are read once per process, so the test runs itself again
    /// with the needed environment.
    #[test]
    fn lookup_env() {
        const CHILD: &str = "ESMETRICS_LOOKUP_ENV_CHILD";
        if std::env::var_os(CHILD).is_some() {
            assert_eq!(super::lookup_env("foo"), Some("bar"));
            assert_eq!(super::lookup_env("bar"), None);
            return;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "envtemplate::tests::lookup_env"])
            .env(CHILD, "1")
            .env("foo", "bar")
            .env_remove("bar")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success() && stdout.contains("1 passed"), "{stdout}");
    }

    // The Go test replaces the global map; the port uses the function behind the public ones.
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
            assert_eq!(expand(&m, s.as_bytes()), want.as_bytes(), "{s:?}");
        }
        assert_eq!(replace_bytes(b"a %{unterminated"), b"a %{unterminated");
        assert_eq!(replace_bytes(b"\xffabc"), b"\xffabc");
    }
}
