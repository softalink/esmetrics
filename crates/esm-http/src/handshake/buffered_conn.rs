use std::io::{self, BufReader, BufWriter, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use anyhow::Result;
use esm_encoding::zstd;
use esm_runtime::clock;
use parking_lot::Mutex;

use super::conn::{Conn, timeout};

const BUFFER_SIZE: usize = 64 * 1024;

/// Adapts a shared [`Conn`] to `Read` and `Write`.
struct Raw(Arc<dyn Conn>);

impl Read for Raw {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Raw {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// A connection after the handshake: buffered or zstd compressed in each direction.
pub struct BufferedConn {
    conn: Arc<dyn Conn>,
    /// The peer speaks the version without RPC support.
    pub is_legacy: bool,
    reader: Mutex<Box<dyn Read + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    read_deadline: AtomicI64,
    write_deadline: AtomicI64,
}

fn check(deadline: &AtomicI64) -> io::Result<()> {
    let deadline = deadline.load(Ordering::Acquire);
    if deadline != 0 && clock::monotonic_nanos() > deadline {
        return Err(timeout());
    }
    Ok(())
}

impl BufferedConn {
    pub(crate) fn new(conn: Arc<dyn Conn>, compression_level: i32, read_compressed: bool) -> Result<Self> {
        let writer: Box<dyn Write + Send> = if compression_level <= 0 {
            Box::new(BufWriter::with_capacity(BUFFER_SIZE, Raw(Arc::clone(&conn))))
        } else {
            Box::new(zstd::Writer::new(Raw(Arc::clone(&conn)), compression_level)?)
        };
        let reader: Box<dyn Read + Send> = if read_compressed {
            Box::new(zstd::Reader::new(Raw(Arc::clone(&conn))))
        } else {
            Box::new(BufReader::with_capacity(BUFFER_SIZE, Raw(Arc::clone(&conn))))
        };
        Ok(Self {
            conn,
            is_legacy: false,
            reader: Mutex::new(reader),
            writer: Mutex::new(writer),
            read_deadline: AtomicI64::new(0),
            write_deadline: AtomicI64::new(0),
        })
    }

    /// The connection without buffers.
    pub(crate) fn raw(&self) -> &dyn Conn {
        &*self.conn
    }
}

/// For readers and parsers which take `std` streams.
impl Read for &BufferedConn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        Conn::read(*self, buf)
    }
}

/// See the implementation of [`Conn`].
impl Write for &BufferedConn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Conn::write(*self, buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Conn::flush(*self)
    }
}

/// `write` only buffers; call `flush` to send.
impl Conn for BufferedConn {
    fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
        check(&self.read_deadline)?;
        self.reader.lock().read(buf)
    }

    fn write(&self, buf: &[u8]) -> io::Result<usize> {
        check(&self.write_deadline)?;
        self.writer.lock().write(buf)
    }

    fn flush(&self) -> io::Result<()> {
        self.writer.lock().flush()
    }

    fn set_read_deadline(&self, deadline: Option<i64>) -> io::Result<()> {
        self.read_deadline.store(deadline.unwrap_or(0), Ordering::Release);
        self.conn.set_read_deadline(deadline)
    }

    fn set_write_deadline(&self, deadline: Option<i64>) -> io::Result<()> {
        self.write_deadline.store(deadline.unwrap_or(0), Ordering::Release);
        self.conn.set_write_deadline(deadline)
    }

    fn close(&self) {
        self.conn.close();
    }

    fn remote_addr(&self) -> String {
        self.conn.remote_addr()
    }
}
