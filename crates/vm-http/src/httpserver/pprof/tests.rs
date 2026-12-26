use super::redact_args;

#[test]
fn cmdline_masks_secret_flags() {
    let args = |a: &[&str]| a.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    let got = redact_args(&args(&[
        "/bin/vm",
        "-httpAuth.password=p1",
        "--metricsAuthKey=k2",
        "-flagsAuthKey",
        "k3",
        "--pprofAuthKey",
        "-k4",
        "-pushmetrics.url=http://u:p5@h/x",
        "-pushmetrics.header",
        "Authorization: p6",
        "-storageDataPath=/data",
        "-unknown.url",
        "http://u:p7@h/y",
        "-http.disableKeepAlive",
        "-httpListenAddr=:8428",
    ]));
    assert_eq!(
        got,
        args(&[
            "/bin/vm",
            "-httpAuth.password=secret",
            "--metricsAuthKey=secret",
            "-flagsAuthKey",
            "secret",
            "--pprofAuthKey",
            "secret",
            "-pushmetrics.url=secret",
            "-pushmetrics.header",
            "secret",
            "-storageDataPath=/data",
            "-unknown.url",
            "http://xxxxx@h/y",
            "-http.disableKeepAlive",
            "-httpListenAddr=:8428",
        ])
    );
}
