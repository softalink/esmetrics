use super::*;

#[test]
fn connection_strings() {
    let f = |s: &str, url: &str, account: Option<(&str, &str)>| {
        assert_eq!(parse_connection_string(s).unwrap(), (url.to_owned(), account), "{s}");
    };
    let key = Some(("acc", "a2V5=="));
    f("AccountName=acc;AccountKey=a2V5==;", "https://acc.blob.core.windows.net/", key);
    f(
        "DefaultEndpointsProtocol=http;AccountName=acc;AccountKey=a2V5==;EndpointSuffix=x.y",
        "http://acc.blob.x.y/",
        key,
    );
    f("AccountName=acc;AccountKey=a2V5==;BlobEndpoint=http://h:1/acc", "http://h:1/acc/", key);
    f("BlobEndpoint=https://h/;SharedAccessSignature=sv=1&sig=x%3D", "https://h/?sv=1&sig=x%3D", None);

    let f = |s: &str, want: &str| {
        let err = parse_connection_string(s).unwrap_err().to_string();
        assert!(err.starts_with(want), "{err}");
    };
    f("", "connection string is either blank or malformed");
    f("AccountKey=x", "connection string needs either AccountName or BlobEndpoint");
    f("AccountName=x", "connection string needs either AccountKey or SharedAccessSignature");
}

#[test]
fn retry_delays() {
    let unit = Duration::from_secs(4);
    for _ in 0..100 {
        let first = retry_delay(1, unit);
        assert!(first >= Duration::from_millis(3200) && first < Duration::from_millis(5200), "{first:?}");
        assert_eq!(retry_delay(10, unit), Duration::from_secs(120));
        assert_eq!(retry_delay(u32::MAX, unit), Duration::from_secs(120));
    }
    let after = |name: &'static str, value: &str| {
        let mut response = Response::new(503, "");
        response.headers.set(name, value);
        retry_after(&response)
    };
    assert_eq!(after("Retry-After", "7"), Some(Duration::from_secs(7)));
    assert_eq!(after("x-ms-retry-after-ms", "7"), Some(Duration::from_millis(7)));
    assert_eq!(after("Retry-After", "Fri, 01 Jan"), None);
}
