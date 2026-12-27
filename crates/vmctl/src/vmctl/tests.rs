use vm_http::client::Request;

use super::*;

#[test]
fn new_auth_config() {
    let f = |username, password, bearer_token, headers, host_expected: &str, headers_expected: &[(&str, &str)]| {
        let ac = super::new_auth_config(username, password, bearer_token, headers).unwrap();
        let mut req = Request::get("http://foo").unwrap();
        ac.set_headers(&mut req, true).unwrap();
        assert_eq!(req.effective_host(), host_expected);
        let got: Vec<(&str, &str)> = req.headers.iter().collect();
        assert_eq!(got.len(), headers_expected.len(), "{got:?}");
        for (name, value) in headers_expected {
            assert_eq!(req.headers.value(name), *value, "{name}");
        }
    };

    // no auth
    f("", "", "", "", "foo", &[]);

    // basic auth
    f("foo", "bar", "", "", "foo", &[("Authorization", "Basic Zm9vOmJhcg==")]);

    // bearer token
    f("", "", "secret", "", "foo", &[("Authorization", "Bearer secret")]);

    // custom headers
    f("", "", "", "X-Foo: bar^^x-baz:  qux ", "foo", &[("X-Foo", "bar"), ("X-Baz", "qux")]);

    // custom Host + custom headers
    f("", "", "", "X-Foo: bar^^x-baz:  qux ^^host: sub.foo", "sub.foo", &[("X-Foo", "bar"), ("X-Baz", "qux")]);
}

#[test]
fn new_auth_config_failure() {
    let f = |username, password, bearer_token, headers| {
        assert!(super::new_auth_config(username, password, bearer_token, headers).is_err());
    };

    // basic auth and bearer token at the same time
    f("foo", "bar", "secret", "");

    // header without ':'
    f("", "", "", "X-Foo");
}
