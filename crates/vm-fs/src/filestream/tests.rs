use super::*;
use crate::fs::{must_read_data, must_write_data};

fn check(nocache: bool, data: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("nocache_test.txt");
    let mut w = Writer::must_create(&path, nocache);
    write!(w, "{data}").unwrap();
    w.must_close();

    let mut r = Reader::must_open(&path, nocache);
    let mut buf = vec![0; data.len()];
    r.read_exact(&mut buf).unwrap();
    assert!(buf == data.as_bytes(), "unexpected data read, len={}", data.len());
    r.must_close();
}

#[test]
fn write_read() {
    for data in ["", "foobar", "a\nb\nc\n"] {
        check(false, data);
        check(true, data);
    }
    let mut data = String::new();
    while (data.len() as u64) < 3 * DONT_NEED_BLOCK_SIZE {
        let line = format!("line {}\n", data.len());
        data.push_str(&line);
    }
    check(false, &data);
    check(true, &data);
}

#[test]
fn buffers_across_chunk_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let data: Vec<u8> = (0..500_000u32).map(|i| (i % 251) as u8).collect();
    let (a, b) = (dir.path().join("a"), dir.path().join("b"));

    let mut writers = (None, None);
    let mut creator = ParallelFileCreator::new();
    creator.add(&a, &mut writers.0, false);
    creator.add(&b, &mut writers.1, true);
    creator.run();
    let mut w = writers.0.unwrap();
    // Small, buffer-sized and larger-than-buffer chunks.
    let mut rest = data.as_slice();
    for n in [1, 4095, 4097, 70_000, 200_000, 3].into_iter().cycle() {
        let (chunk, tail) = rest.split_at(n.min(rest.len()));
        must_write_data(&mut w, chunk);
        rest = tail;
        if rest.is_empty() {
            break;
        }
    }
    w.must_close();
    drop(writers.1);

    let mut stream = ParallelStreamWriter::new();
    stream.add(&b, |w| w.write_all(&data));
    stream.run();

    let mut readers = (None, None);
    let mut opener = ParallelFileOpener::new();
    opener.add(&a, &mut readers.0, false);
    opener.add(&b, &mut readers.1, true);
    opener.run();
    for r in [readers.0, readers.1] {
        let mut r = r.unwrap();
        let mut got = vec![0; data.len()];
        for chunk in got.chunks_mut(7001) {
            must_read_data(&mut r, chunk);
        }
        assert!(got == data);
        // At the end of the stream the buffer is left untouched.
        let mut tail = [7; 4];
        must_read_data(&mut r, &mut tail);
        assert_eq!(tail, [7; 4]);
    }

    let mut w = Writer::open_at(&a, 2, false).unwrap();
    must_write_data(&mut w, b"xy");
    w.must_close();
    let mut r = Reader::open_at(&a, 1, false).unwrap();
    let mut got = [0; 4];
    must_read_data(&mut r, &mut got);
    assert_eq!(got, [1, b'x', b'y', 4]);
}

#[cfg(unix)]
#[test]
fn write_error_is_sticky() {
    let mut w = Writer::must_create("/dev/full", false);
    // Larger than any buffer, so it bypasses the buffer.
    let err = w.write_all(&vec![0; 300_000]).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::StorageFull);
    assert_eq!(w.write(b"x").unwrap_err().kind(), io::ErrorKind::StorageFull);
    assert_eq!(w.flush().unwrap_err().kind(), io::ErrorKind::StorageFull);
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.must_close())).unwrap_err();
    let msg = panic.downcast_ref::<String>().expect("a formatted panic message");
    assert!(msg.starts_with("FATAL: cannot flush buffered data to file \"/dev/full\""), "{msg}");
}

#[cfg(unix)]
#[test]
fn partly_written_buffer_is_not_written_again() {
    use std::os::fd::AsRawFd;

    let (mut rx, tx) = io::pipe().unwrap();
    let fd = tx.as_raw_fd();
    // SAFETY: the descriptor is owned by `tx`.
    unsafe {
        assert!(libc::fcntl(fd, libc::F_SETPIPE_SZ, 4096) > 0);
        assert_eq!(libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK), 0);
    }
    let mut w = Writer::new("pipe".into(), File::from(std::os::fd::OwnedFd::from(tx)), false);
    // Stays in the buffer, which is larger than the pipe.
    let data = vec![1; w.buf.len()];
    assert!(data.len() > 4096);
    w.write_all(&data).unwrap();
    assert_eq!(w.flush().unwrap_err().kind(), io::ErrorKind::WouldBlock);
    let mut written = vec![0; data.len()];
    let n = rx.read(&mut written).unwrap();
    assert!(n > 0 && n < data.len());
    // The pipe has room again, but the writer has failed for good.
    assert!(w.flush().is_err());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.must_close())).is_err());
    // The panic left the pipe open, so read only what is there.
    // SAFETY: the descriptor is owned by `rx`.
    assert_eq!(unsafe { libc::fcntl(rx.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) }, 0);
    assert_eq!(rx.read(&mut written).unwrap_or(0), 0, "the prefix was written twice");
}
