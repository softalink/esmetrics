// Generated from lib/promrelabel/scrape_url_test.go.
use super::*;

#[test]
fn get_scrape_url() {
    let f = |labels_str: &str, url: &str, address: &str| {
        let labels = Labels::must_from_string(labels_str);
        let got = super::get_scrape_url(&labels, &Default::default());
        assert_eq!((got.0.as_str(), got.1.as_str()), (url, address), "{labels_str}");
    };
    f("{}", "", "");
    f(r#"{foo="bar"}"#, "", "");
    f(r#"{__address__="foo"}"#, "http://foo/metrics", "foo:80");
    f(r#"{__address__="foo:1234"}"#, "http://foo:1234/metrics", "foo:1234");
    f(r#"{__address__="foo",__scheme__="https"}"#, "https://foo/metrics", "foo:443");
    f(r#"{__address__="foo:1234",__scheme__="https"}"#, "https://foo:1234/metrics", "foo:1234");
    f(r#"{__address__="foo",__metrics_path__="abc"}"#, "http://foo/abc", "foo:80");
    f(r#"{__address__="foo",__metrics_path__="/abc"}"#, "http://foo/abc", "foo:80");
    f(r#"{__address__="foo",__metrics_path__="/ab/c?d=ef&aa=bb"}"#, "http://foo/ab/c?d=ef&aa=bb", "foo:80");
    f(r#"{__address__="foo",__param_x="y"}"#, "http://foo/metrics?x=y", "foo:80");
    f(r#"{__address__="foo",__param_x="y",__param_y="aa"}"#, "http://foo/metrics?x=y&y=aa", "foo:80");
    f(r#"{__address__="foo",__param_x="y",__metrics_path__="?abc=de"}"#, "http://foo/?abc=de&x=y", "foo:80");
    f(r#"{__address__="foo",__param_abc="y",__metrics_path__="?abc=de"}"#, "http://foo/?abc=de&abc=y", "foo:80");
    f(r#"{__address__="foo/bar/baz?abc=de"}"#, "http://foo/bar/baz?abc=de", "foo:80");
    f(r#"{__address__="foo:784/bar/baz?abc=de"}"#, "http://foo:784/bar/baz?abc=de", "foo:784");
    f(r#"{__address__="foo:784/bar/baz?abc=de",__param_xx="yy"}"#, "http://foo:784/bar/baz?abc=de&xx=yy", "foo:784");
    f(
        r#"{__address__="foo:784/bar/baz?abc=de",__param_xx="yy",__scheme__="https"}"#,
        "https://foo:784/bar/baz?abc=de&xx=yy",
        "foo:784",
    );
    f(r#"{__address__="http://foo/bar/baz?abc=de",__param_xx="yy"}"#, "http://foo/bar/baz?abc=de&xx=yy", "foo:80");
    f(r#"{__address__="https://foo/bar/baz?abc=de",__param_xx="yy"}"#, "https://foo/bar/baz?abc=de&xx=yy", "foo:443");
    f(r#"{__address__="foo:80"}"#, "http://foo:80/metrics", "foo:80");
    f(r#"{__address__="foo:443"}"#, "http://foo:443/metrics", "foo:443");
    f(r#"{__address__="http://foo"}"#, "http://foo/metrics", "foo:80");
    f(r#"{__address__="https://foo"}"#, "https://foo/metrics", "foo:443");
    f(r#"{__address__="http://foo:80"}"#, "http://foo:80/metrics", "foo:80");
    f(r#"{__address__="https://foo:443"}"#, "https://foo:443/metrics", "foo:443");
}
