//! A test of `netstorage_test.go` which sets a flag, so it has its own process.
use esm_runtime::flagutil;
use esselect::netstorage::StorageNodes;

/// Named like the Go package, so `tools/test_manifest.py` finds the test.
mod netstorage {
    use super::*;

    #[test]
    fn init_stop_nodes() {
        flagutil::parse_args(["-vmstorageDialTimeout=1ms".to_owned()]).expect("cannot set vmstorageDialTimeout flag");
        let init_stop = |addrs: &[&str]| {
            let addrs: Vec<String> = addrs.iter().map(|&a| a.to_owned()).collect();
            for _ in 0..3 {
                let nodes = StorageNodes::new(&addrs);
                std::thread::yield_now();
                nodes.must_stop();
            }
        };
        init_stop(&["host1", "host2"]);

        // Try initializing the netstorage with bigger number of nodes
        init_stop(&["host1", "host2", "host3"]);

        // Try initializing the netstorage with smaller number of nodes
        init_stop(&["host1"]);
    }
}
