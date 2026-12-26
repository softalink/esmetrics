//! Inserts into a storage without free disk space.
mod support;

use support::post;

#[test]
fn read_only() {
    let _dir = support::start(&["-storage.minFreeDiskSpaceBytes=1000000TB"], Default::default());
    for body in ["m v=1", ""] {
        let res = post("/write", body);
        assert_eq!(res.status, 503, "{body:?}: {}", res.body);
        assert!(res.body.contains("cannot store metrics: the storage is in read-only mode"), "{}", res.body);
    }
    let res = post("/api/v1/import/prometheus", "m 1\n");
    assert_eq!(res.status, 503, "{}", res.body);
    assert!(res.body.contains("cannot flush metric bufs: cannot store metrics: "), "{}", res.body);
    support::stop();
}
