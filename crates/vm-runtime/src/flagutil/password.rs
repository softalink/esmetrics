//! `flagutil.Password`.
use parking_lot::Mutex;

use super::FlagValue;

#[derive(Clone, Debug, Default)]
struct State {
    value: String,
    /// A url or a file path to re-read the password from; empty for a literal password.
    source_path: String,
    next_refresh: u64,
}

/// A flag holding a password. `file://` and `http://` values are re-read automatically.
#[derive(Default)]
pub struct Password {
    name: &'static str,
    state: Mutex<State>,
}

impl Clone for Password {
    fn clone(&self) -> Self {
        Self { name: self.name, state: Mutex::new(self.state.lock().clone()) }
    }
}

impl Password {
    /// `name` is the flag name, used in messages.
    pub fn new(name: &'static str) -> Self {
        Self { name, state: Mutex::default() }
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    /// Returns the current password, re-reading it from its source at most every 2 seconds.
    pub fn get_password(&self) -> String {
        let mut s = self.state.lock();
        let now = crate::clock::now_secs();
        if s.source_path.is_empty() || now < s.next_refresh {
            return s.value.clone();
        }
        s.next_refresh = now + 2;
        let source_path = s.source_path.clone();
        // The source may be slow, so the other callers get the previous password meanwhile.
        drop(s);
        let result = crate::fscore::read_password_from_file_or_http(&source_path);
        let mut s = self.state.lock();
        match result {
            Ok(value) => s.value = value,
            // The logger may be uninitialized yet.
            Err(err) => eprintln!(
                "flagutil: fall back to the previous password for -{}, since failed to re-read it from {:?}: {err:#}",
                self.name,
                crate::redact::url(&source_path)
            ),
        }
        s.value.clone()
    }
}

/// An unguessable placeholder of 64 characters, used until the source is read.
fn random_value() -> String {
    let mut buf = [0u8; 64];
    let mut filled = 0;
    while filled < buf.len() {
        // SAFETY: the pointer and length describe the unfilled tail of `buf`.
        let n = unsafe { libc::getrandom(buf[filled..].as_mut_ptr().cast(), buf.len() - filled, 0) };
        match usize::try_from(n) {
            Ok(n) => filled += n,
            Err(_) if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => panic!("FATAL: cannot read random data: {}", std::io::Error::last_os_error()),
        }
    }
    // 64 printable ASCII characters, 6 random bits each.
    buf.iter().map(|b| char::from(b'0' + (b & 63))).collect()
}

impl FlagValue for Password {
    // Both the value and the zero value render as "secret", so `-help` shows no default.
    const ZERO_STRING: Option<&'static str> = Some("secret");

    fn parse(s: &str) -> Result<Self, String> {
        let mut p = Self::default();
        p.set(s)?;
        Ok(p)
    }

    fn set(&mut self, value: &str) -> Result<(), String> {
        let s = self.state.get_mut();
        s.next_refresh = 0;
        // The source may not exist yet, so it is read on the first access.
        let source = value
            .strip_prefix("file://")
            .or_else(|| (value.starts_with("http://") || value.starts_with("https://")).then_some(value));
        match source {
            Some(path) => {
                s.source_path = path.to_owned();
                s.value = random_value();
            }
            None => {
                s.source_path = String::new();
                s.value = value.to_owned();
            }
        }
        Ok(())
    }

    fn to_flag_string(&self) -> String {
        "secret".to_owned()
    }

    fn usage_suffix(name: &str, _: &Self, _: &str) -> String {
        format!(
            "\nFlag value can be read from the given file when using -{name}=file:///abs/path/to/file or \
             -{name}=file://./relative/path/to/file.\nFlag value can be read from the given http/https url when using \
             -{name}=http://host/path or -{name}=https://host/path"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password() {
        let mut p = Password::new("foo");
        assert_eq!(p.to_flag_string(), "secret");
        let check = |p: &Password, want: &str| {
            for _ in 0..5 {
                assert_eq!(p.get_password(), want);
                assert_eq!(p.to_flag_string(), "secret");
            }
        };
        p.set("top-secret-password").unwrap();
        check(&p, "top-secret-password");
        // Relative and absolute paths.
        p.set("file://testdata/password.txt").unwrap();
        check(&p, "foo-bar-baz");
        let abs = std::path::absolute("testdata/password.txt").unwrap();
        p.set(&format!("file://{}", abs.display())).unwrap();
        check(&p, "foo-bar-baz");
        // A url nobody listens on: the random 64-byte password stays.
        p.set("http://127.0.0.1:56283/aaa/bb?cc=dd").unwrap();
        for _ in 0..5 {
            assert_eq!(p.get_password().len(), 64);
            assert_eq!(p.to_flag_string(), "secret");
        }
    }

    #[test]
    fn slow_source_does_not_block_other_callers() {
        use std::io::{Read, Write};
        use std::sync::{Arc, mpsc};
        use std::time::Duration;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut p = Password::new("foo");
        p.set(&format!("http://{}/p", listener.local_addr().unwrap())).unwrap();
        let p = Arc::new(p);
        let (accepted_tx, accepted) = mpsc::channel();
        let (release, release_rx) = mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut conn, _) = listener.accept().unwrap();
            let _ = conn.read(&mut [0; 1024]).unwrap();
            accepted_tx.send(()).unwrap();
            // Answers once the other caller has returned, or after a timeout.
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
            conn.write_all(b"HTTP/1.0 200 OK\r\n\r\nfetched").unwrap();
        });
        let refresher = std::thread::spawn({
            let p = Arc::clone(&p);
            move || p.get_password()
        });
        accepted.recv().unwrap();
        let start = std::time::Instant::now();
        // The previous value is the random placeholder.
        assert_eq!(p.get_password().len(), 64);
        assert!(start.elapsed() < Duration::from_secs(2), "blocked for {:?}", start.elapsed());
        release.send(()).unwrap();
        assert_eq!(refresher.join().unwrap(), "fetched");
        server.join().unwrap();
    }
}
