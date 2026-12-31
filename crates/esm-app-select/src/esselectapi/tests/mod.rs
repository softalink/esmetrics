//! `server_test.go`: the RPC protocol, served by fake APIs.
mod cancel;
mod requests;

use std::net::TcpStream;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, bail};
use esm_encoding::encoding;
use esm_http::handshake::{self, BufferedConn, Conn as _, SocketConn};
use esm_runtime::querytracer::Tracer;
use esm_storage::storage::index_db::TsdbStatus;
use esm_storage::storage::metricnamestats::StatsResult;
use esm_storage::storage::metricsmetadata;
use esm_storage::storage::time::TimeRange;
use esm_storage::storage::{MetricRow, SearchQuery, SearchTagFilter, TenantToken};
use esm_storage::tenant::Tenant;
use parking_lot::Mutex;

use super::{Api, BlockIterator, Context, ContextError, Limits, Server};

/// The arguments of the last API call.
#[derive(Default)]
struct Got {
    sq: Option<SearchQuery>,
    label_name: Vec<u8>,
    limit: usize,
    account_id: u32,
    project_id: u32,
    tr: TimeRange,
    tag_value_prefix: Vec<u8>,
    delimiter: u8,
    tt: Option<TenantToken>,
    le: i64,
    mrs: Vec<MetricRow>,
    calls: usize,
    closed: bool,
}

/// What the API calls return.
#[derive(Default)]
struct Reply {
    err: &'static str,
    names: Vec<Vec<u8>>,
    tenants: Vec<String>,
    n: u64,
    status: TsdbStatus,
    stats: StatsResult,
    rows: Vec<Arc<metricsmetadata::Row>>,
    blocks: Vec<Vec<u8>>,
}

#[derive(Default)]
struct Fake {
    got: Mutex<Got>,
    reply: Mutex<Reply>,
}

impl Fake {
    /// Forgets the previous call and sets the reply to the next one.
    fn reset(&self, reply: Reply) {
        *self.got.lock() = Got::default();
        *self.reply.lock() = reply;
    }

    fn reply<T>(&self, record: impl FnOnce(&mut Got), value: impl FnOnce(&Reply) -> T) -> Result<T> {
        record(&mut self.got.lock());
        let reply = self.reply.lock();
        if !reply.err.is_empty() {
            bail!("{}", reply.err);
        }
        Ok(value(&reply))
    }
}

struct FakeBlocks<'a> {
    blocks: std::vec::IntoIter<Vec<u8>>,
    api: &'a Fake,
}

impl BlockIterator for FakeBlocks<'_> {
    fn next_block(&mut self, _ctx: &Context, dst: &mut Vec<u8>) -> Result<bool> {
        let Some(block) = self.blocks.next() else { return Ok(false) };
        dst.clear();
        dst.extend_from_slice(&block);
        Ok(true)
    }
}

impl Drop for FakeBlocks<'_> {
    fn drop(&mut self) {
        self.api.got.lock().closed = true;
    }
}

impl Api for Arc<Fake> {
    fn init_search<'a>(&'a self, _: &Context, _: &Tracer, sq: &SearchQuery) -> Result<Box<dyn BlockIterator + 'a>> {
        let blocks = self.reply(|g| g.sq = Some(sq.clone()), |r| r.blocks.clone())?;
        Ok(Box::new(FakeBlocks { blocks: blocks.into_iter(), api: self }))
    }

    fn search_metric_names(&self, _: &Context, _: &Tracer, sq: &SearchQuery) -> Result<Vec<Vec<u8>>> {
        self.reply(|g| g.sq = Some(sq.clone()), |r| r.names.clone())
    }

    fn label_values(
        &self,
        _: &Context,
        _: &Tracer,
        sq: &SearchQuery,
        label_name: &[u8],
        max_label_values: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let record = |g: &mut Got| {
            g.sq = Some(sq.clone());
            g.label_name = label_name.to_vec();
            g.limit = max_label_values;
        };
        self.reply(record, |r| r.names.clone())
    }

    fn tag_value_suffixes(
        &self,
        _: &Context,
        _: &Tracer,
        account_id: u32,
        project_id: u32,
        tr: TimeRange,
        tag_key: &[u8],
        tag_value_prefix: &[u8],
        delimiter: u8,
        max_suffixes: usize,
    ) -> Result<Vec<Vec<u8>>> {
        let record = |g: &mut Got| {
            g.account_id = account_id;
            g.project_id = project_id;
            g.tr = tr;
            g.label_name = tag_key.to_vec();
            g.tag_value_prefix = tag_value_prefix.to_vec();
            g.delimiter = delimiter;
            g.limit = max_suffixes;
        };
        self.reply(record, |r| r.names.clone())
    }

    fn label_names(&self, _: &Context, _: &Tracer, sq: &SearchQuery, max_label_names: usize) -> Result<Vec<Vec<u8>>> {
        let record = |g: &mut Got| {
            g.sq = Some(sq.clone());
            g.limit = max_label_names;
        };
        self.reply(record, |r| r.names.clone())
    }

    fn series_count(&self, _: &Context, _: &Tracer, account_id: u32, project_id: u32) -> Result<u64> {
        let record = |g: &mut Got| {
            g.account_id = account_id;
            g.project_id = project_id;
        };
        self.reply(record, |r| r.n)
    }

    fn tsdb_status(
        &self,
        _: &Context,
        _: &Tracer,
        sq: &SearchQuery,
        focus_label: &[u8],
        top_n: usize,
    ) -> Result<TsdbStatus> {
        let record = |g: &mut Got| {
            g.sq = Some(sq.clone());
            g.label_name = focus_label.to_vec();
            g.limit = top_n;
        };
        self.reply(record, |r| r.status.clone())
    }

    fn delete_series(&self, _: &Context, _: &Tracer, sq: &SearchQuery) -> Result<usize> {
        self.reply(|g| g.sq = Some(sq.clone()), |r| r.n as usize)
    }

    fn register_metric_names(&self, _: &Context, _: &Tracer, mrs: &[MetricRow]) -> Result<()> {
        self.reply(|g| g.mrs = mrs.to_vec(), |_| ())
    }

    fn tenants(&self, _: &Context, _: &Tracer, tr: TimeRange) -> Result<Vec<String>> {
        self.reply(|g| g.tr = tr, |r| r.tenants.clone())
    }

    fn metric_names_usage_stats(
        &self,
        _: &Context,
        _: &Tracer,
        tt: Option<&TenantToken>,
        limit: usize,
        le: i64,
        match_pattern: &str,
    ) -> Result<StatsResult> {
        let record = |g: &mut Got| {
            g.tt = tt.copied();
            g.limit = limit;
            g.le = le;
            g.label_name = match_pattern.as_bytes().to_vec();
        };
        self.reply(record, |r| r.stats.clone())
    }

    fn reset_metric_names_usage_stats(&self, _: &Tracer) -> Result<()> {
        self.got.lock().calls += 1;
        Ok(())
    }

    fn metadata_records(
        &self,
        _: &Context,
        _: &Tracer,
        tt: Option<&TenantToken>,
        limit: usize,
        metric_name: &[u8],
    ) -> Result<Vec<Arc<metricsmetadata::Row>>> {
        let record = |g: &mut Got| {
            g.tt = tt.copied();
            g.limit = limit;
            g.label_name = metric_name.to_vec();
        };
        self.reply(record, |r| r.rows.clone())
    }
}

fn start_server(api: Box<dyn Api>) -> Server {
    let limits = Limits {
        max_concurrent_requests: 1,
        max_concurrent_requests_flag_name: "unused",
        max_queue_duration: Duration::from_secs(1),
        max_queue_duration_flag_name: "unused",
    };
    Server::new("localhost:0", api, limits, true).expect("cannot create a server")
}

fn start_fake() -> (Arc<Fake>, Server, Client) {
    let api = Arc::new(Fake::default());
    let server = start_server(Box::new(Arc::clone(&api)));
    let client = Client::new(&server);
    (api, server, client)
}

/// The `vmselect` side of a connection.
struct Client {
    bc: BufferedConn,
}

impl Client {
    fn new(server: &Server) -> Self {
        let stream = TcpStream::connect(server.local_addr()).expect("could not connect to server");
        let bc = handshake::esselect_client(Arc::new(SocketConn::new(stream)), 0)
            .expect("could not setup vmselect connection");
        Self { bc }
    }

    fn close(self) {
        self.bc.close();
    }

    fn write(&self, mut data: &[u8]) {
        while !data.is_empty() {
            let n = self.bc.write(data).expect("could not write to conn");
            data = &data[n..];
        }
        self.bc.flush().expect("could not flush");
    }

    fn write_rpc_name(&self, name: &str, timeout_secs: u32) {
        self.write_bytes(name.as_bytes());
        self.write_bool(false);
        self.write_u32(timeout_secs);
    }

    fn write_bytes(&self, data: &[u8]) {
        self.write_u64(data.len() as u64);
        self.write(data);
    }

    fn write_bool(&self, b: bool) {
        self.write(&[u8::from(b)]);
    }

    fn write_u32(&self, n: u32) {
        self.write(&n.to_be_bytes());
    }

    fn write_u64(&self, n: u64) {
        self.write(&n.to_be_bytes());
    }

    fn write_i64(&self, n: i64) {
        let mut buf = Vec::new();
        encoding::marshal_int64(&mut buf, n);
        self.write(&buf);
    }

    fn write_search_query(&self, sq: &SearchQuery) {
        let mut buf = Vec::new();
        sq.tenant_tokens[0].marshal(&mut buf);
        sq.marshal_without_tenant(&mut buf);
        self.write_bytes(&buf);
    }

    fn read_exact(&self, buf: &mut [u8]) -> std::io::Result<()> {
        let mut n = 0;
        while n < buf.len() {
            match self.bc.read(&mut buf[n..])? {
                0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                read => n += read,
            }
        }
        Ok(())
    }

    fn read_u64(&self) -> u64 {
        let mut buf = [0; 8];
        self.read_exact(&mut buf).expect("could not read uint64");
        u64::from_be_bytes(buf)
    }

    fn read_bytes(&self) -> Vec<u8> {
        let size = self.read_u64();
        assert!(size <= 64 * 1024, "too big data size: {size}");
        let mut data = vec![0; size as usize];
        self.read_exact(&mut data).expect("cannot read bytes");
        data
    }

    fn read_string(&self) -> String {
        String::from_utf8(self.read_bytes()).expect("not UTF-8")
    }

    /// Reads strings up to the empty one.
    fn read_list(&self) -> Vec<Vec<u8>> {
        std::iter::from_fn(|| Some(self.read_bytes()).filter(|v| !v.is_empty())).collect()
    }

    /// All the tests disable query tracing.
    fn read_empty_trace(&self) {
        assert_eq!(self.read_string(), "", "unexpected trace");
    }
}

fn tf(key: &[u8], value: &[u8], is_negative: bool, is_regexp: bool) -> SearchTagFilter {
    SearchTagFilter { key: key.to_vec(), value: value.to_vec(), is_negative, is_regexp }
}

fn new_search_query() -> SearchQuery {
    let tfss = vec![
        vec![tf(b"", b"metric1", false, false), tf(b"label2", b"value2", true, false)],
        vec![tf(b"", b"metric3", false, true), tf(b"label4", b"value4", true, true)],
    ];
    let mut sq = SearchQuery::new(Tenant::default(), 123456789, 987654321, tfss, 1_000_000);
    sq.tenant_tokens = vec![TenantToken { account_id: 12, project_id: 34 }];
    sq.account_id = 12;
    sq.project_id = 34;
    sq
}

fn strings(values: &[&str]) -> Vec<Vec<u8>> {
    values.iter().map(|v| v.as_bytes().to_vec()).collect()
}
