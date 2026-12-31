//! `lib/certwatcher`: notices changes of certificate files.
use std::fs::File;
use std::io::{self, Write};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

use anyhow::Result;
use crossbeam_channel::Receiver;
use esm_runtime::{clock, errorf, infof};
use esm_util::timeutil::{add_jitter_to_duration, wait_or_stop};
use xxhash_rust::xxh64::Xxh64;

const CONTENT_CHECK_INTERVAL: Duration = Duration::from_secs(10);
/// How long a calculated hash is reused.
const HASH_TTL_MILLIS: i64 = 5_000;

/// The paths of a certificate. Empty ones are ignored.
#[derive(Debug)]
pub struct SslConfig {
    ca_file_path: String,
    cert_file_path: String,
    key_file_path: String,
    current_config_hash: AtomicU64,
    check_deadline: AtomicI64,
}

/// Calls `on_update` whenever the content of the files in `sc` has changed, until `stop` receives a
/// message or gets disconnected. A failed update is tried again at the next check.
pub fn run(sc: &SslConfig, stop: &Receiver<()>, mut on_update: impl FnMut() -> Result<()>) {
    if !sc.is_set() {
        return;
    }
    infof!(
        "start watching for ssl certificate changes for ca_file_path={:?}, cert_file_path={:?}, key_file_path={:?}",
        sc.ca_file_path,
        sc.cert_file_path,
        sc.key_file_path
    );
    let interval = add_jitter_to_duration(CONTENT_CHECK_INTERVAL);
    let mut current_hash = sc.config_hash();
    while wait_or_stop(interval, stop) {
        let new_hash = sc.config_hash();
        if new_hash == current_hash {
            continue;
        }
        if let Err(err) = on_update() {
            errorf!("error at certwatcher callback: {:#}", err);
            continue;
        }
        current_hash = new_hash;
    }
}

struct HashWriter(Xxh64);

impl Write for HashWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.update(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl SslConfig {
    pub fn new(ca_file_path: &str, cert_file_path: &str, key_file_path: &str) -> Self {
        SslConfig {
            ca_file_path: ca_file_path.to_owned(),
            cert_file_path: cert_file_path.to_owned(),
            key_file_path: key_file_path.to_owned(),
            current_config_hash: AtomicU64::new(0),
            check_deadline: AtomicI64::new(0),
        }
    }

    fn is_set(&self) -> bool {
        !(self.ca_file_path.is_empty() && self.cert_file_path.is_empty() && self.key_file_path.is_empty())
    }

    /// The hash of the files, calculated at most every 5 seconds. Files which can't be read leave
    /// the previous hash in place.
    pub fn config_hash(&self) -> u64 {
        let current = self.current_config_hash.load(Ordering::Acquire);
        let now = clock::now_millis();
        let deadline = self.check_deadline.load(Ordering::Acquire);
        if now < deadline {
            return current;
        }
        let next_deadline = now + HASH_TTL_MILLIS;
        if self.check_deadline.compare_exchange(deadline, next_deadline, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return current;
        }

        let mut digest = HashWriter(Xxh64::new(0));
        let files = [("ca", &self.ca_file_path), ("cert", &self.cert_file_path), ("key", &self.key_file_path)];
        for (label, path) in files.into_iter().filter(|(_, path)| !path.is_empty()) {
            let mut file = match File::open(path) {
                Ok(file) => file,
                Err(err) => {
                    errorf!("cannot open ssl {} file at {:?}: {}", label, path, err);
                    return current;
                }
            };
            if let Err(err) = io::copy(&mut file, &mut digest) {
                errorf!("cannot hash ssl {} file at {:?}: {}", label, path, err);
                return current;
            }
        }
        let new_hash = digest.0.digest();
        self.current_config_hash.store(new_hash, Ordering::Release);
        new_hash
    }
}
