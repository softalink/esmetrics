//! `app/vmctl/remoteread`: reads time series via the remote read protocol of Prometheus.
mod convert;
mod proto;

use std::io::{BufReader, ErrorKind, Read};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use vm_backup::{Context, crc32c};
use vm_encoding::snappy;
use vm_http::Canceler;
use vm_http::client::{Client as HttpClient, Request, Transport};
use vm_runtime::redact;

use crate::backoff::is_canceled;
use crate::secrets::Masker;
use crate::tsdb::chunkenc::{ChunkIter, FLOAT_HISTOGRAM, HISTOGRAM, ValueType, XOR};
use crate::vm::TimeSeries;
use convert::{HistogramSample, convert_histograms, convert_samples};
use proto::{Chunk, ChunkedReadResponse, LabelMatcher, ReadRequest, ReadResponse, Sample};

const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const REMOTE_READ_PATH: &str = "api/v1/read";
/// The biggest frame of a streamed response.
const CHUNKED_READ_LIMIT: u64 = 50_000_000;

/// A callback for processing time series.
pub type StreamCallback<'a> = dyn FnMut(TimeSeries) -> Result<()> + 'a;

/// The params of the [`Client`].
#[derive(Default)]
pub struct Config {
    /// Addr of remote storage.
    pub addr: String,
    pub transport: Transport,
    /// Disables automatic appending of the remote read path.
    pub disable_path_append: bool,
    /// The timeout for HTTP requests in nanoseconds; the default one if it is 0, and none if it is
    /// negative.
    pub timeout: i64,
    pub username: String,
    pub password: String,
    /// Defines whether to use SAMPLES or STREAMED_XOR_CHUNKS mode.
    /// See <https://prometheus.io/docs/prometheus/latest/querying/remote_read_api/#streamed-chunks>
    pub use_stream: bool,
    /// Optional HTTP headers to send with each request, separated by `^^`.
    pub headers: String,
    /// `label=~value` pairs used for read requests.
    pub label_names: Vec<String>,
    pub label_values: Vec<String>,
}

/// An HTTP client for reading time series via remote read protocol.
pub struct Client {
    addr: String,
    disable_path_append: bool,
    client: HttpClient,
    user: String,
    password: String,
    use_stream: bool,
    headers: Vec<(String, String)>,
    matchers: Vec<LabelMatcher>,
    masker: Masker,
}

/// The time range of the requested data.
#[derive(Clone, Copy, Debug)]
pub struct Filter {
    pub start_timestamp_ms: i64,
    pub end_timestamp_ms: i64,
}

fn parse_headers(headers: &str) -> Result<Vec<(String, String)>> {
    if headers.is_empty() {
        return Ok(Vec::new());
    }
    let parse = |(i, h): (usize, &str)| {
        // The header may be a secret, so unlike in Go it isn't shown.
        let (name, value) = h
            .split_once(':')
            .with_context(|| format!("missing ':' in header number {}; expecting \"key: value\" format", i + 1))?;
        Ok((name.trim().to_owned(), value.trim().to_owned()))
    };
    headers.split("^^").enumerate().map(parse).collect()
}

impl Client {
    pub fn new(cfg: Config) -> Result<Client> {
        if cfg.addr.is_empty() {
            bail!("config.Addr can't be empty");
        }
        let headers = parse_headers(&cfg.headers)?;
        if cfg.label_names.len() != cfg.label_values.len() {
            bail!("the number of label names and label values must be the same");
        }
        if cfg.label_names.iter().any(String::is_empty) {
            bail!("label name cannot be empty");
        }
        let matchers = cfg.label_names.into_iter().zip(cfg.label_values);
        let mut client = HttpClient::new(Arc::new(cfg.transport));
        client.timeout = match u64::try_from(cfg.timeout) {
            Ok(0) => Some(DEFAULT_READ_TIMEOUT),
            Ok(nanos) => Some(Duration::from_nanos(nanos)),
            Err(_) => None,
        };
        Ok(Client {
            masker: Masker::new(&cfg.addr, &cfg.username, &cfg.password, "", &cfg.headers),
            addr: cfg.addr.strip_suffix('/').unwrap_or(&cfg.addr).to_owned(),
            disable_path_append: cfg.disable_path_append,
            client,
            user: cfg.username,
            password: cfg.password,
            use_stream: cfg.use_stream,
            headers,
            matchers: matchers.map(|(name, value)| LabelMatcher { name, value }).collect(),
        })
    }

    /// Fetches data from remote read source.
    pub fn read(&self, ctx: &Context, filter: &Filter, callback: &mut StreamCallback<'_>) -> Result<()> {
        let request = ReadRequest {
            start_timestamp_ms: filter.start_timestamp_ms,
            end_timestamp_ms: filter.end_timestamp_ms - 1,
            matchers: &self.matchers,
            accept_streamed_chunks: self.use_stream,
        };
        let mut data = Vec::new();
        snappy::encode(&mut data, &request.marshal());
        self.fetch(ctx, data, callback).map_err(|e| {
            if is_canceled(&e) {
                return anyhow!("fetch request has ben cancelled");
            }
            e.context("error while fetching data from remote storage")
        })
    }

    fn new_request(&self, ctx: &Context, data: Vec<u8>) -> Result<Request> {
        let addr = &self.addr;
        let url = if self.disable_path_append {
            addr.clone()
        } else {
            // by default, we are using a common remote read path
            join_path(addr).ok_or_else(|| {
                let addr = redact::url(addr);
                anyhow!("error create url from addr {addr} and default remote read path /{REMOTE_READ_PATH}")
            })?
        };
        let mut request = Request::new("POST", &url).context("failed to create new HTTP request")?.with_body(data);
        request.cancel = Some(Canceler::from_channel(ctx.done().clone()));
        let headers = &mut request.headers;
        headers.add("Content-Encoding", "snappy");
        headers.add("Accept-Encoding", "snappy");
        let content_type = if self.use_stream {
            "application/x-streamed-protobuf; proto=prometheus.ChunkedReadResponse"
        } else {
            "application/x-protobuf"
        };
        headers.set("Content-Type", content_type);
        headers.set("X-Prometheus-Remote-Read-Version", "0.1.0");
        if !self.user.is_empty() {
            request.set_basic_auth(&self.user, &self.password);
        }
        for (name, value) in &self.headers {
            // The host isn't an ordinary header, and Go ignores it here.
            if !name.eq_ignore_ascii_case("Host") {
                request.headers.add(name, value);
            }
        }
        Ok(request)
    }

    fn fetch(&self, ctx: &Context, data: Vec<u8>, callback: &mut StreamCallback<'_>) -> Result<()> {
        let len = data.len();
        let request = self.new_request(ctx, data)?;
        let url = request.url.redacted();
        let response = self.client.send(request).map_err(|e| {
            // The error holds the size, too, but the chain must stay intact.
            e.context(format!("error while sending request to {url}; Data len {len}({len})"))
        })?;
        let status = response.status;
        if status != 204 && status != 200 {
            let mut body = Vec::new();
            // The status is more important than an error of reading.
            let _ = { response.body }.read_to_end(&mut body);
            bail!("unexpected response code {status} for {url}. Response body {:?}", self.masker.mask(&body));
        }
        if self.use_stream {
            process_stream_response(response.body, callback)
        } else {
            process_response(response.body, callback)
        }
    }
}

/// `url.JoinPath(addr, "/api/v1/read")`
fn join_path(addr: &str) -> Option<String> {
    let mut url = vm_http::url::Url::parse(addr).ok()?;
    let path = vm_backup::join(&url.escaped_path(), REMOTE_READ_PATH);
    url.set_path(&format!("/{}", path.trim_start_matches('/'))).ok()?;
    Some(url.to_string())
}

fn process_response(mut body: impl Read, callback: &mut StreamCallback<'_>) -> Result<()> {
    let (mut data, mut uncompressed) = (Vec::new(), Vec::new());
    body.read_to_end(&mut data).context("error reading response")?;
    snappy::decode(&mut uncompressed, &data, 0).context("error decoding response")?;
    let response = ReadResponse::unmarshal(&uncompressed).context("unable to unmarshal response body")?;
    // response could have no results for the given filter, but that shouldn't be accounted as an error.
    for ts in response.timeseries {
        // A series may switch from float to native histogram representation at some point in time, so the requested time
        // range may contain samples of both types.
        if !ts.samples.is_empty() {
            callback(convert_samples(ts.samples, &ts.labels))?;
        }
        convert_histograms(&ts.histograms, &ts.labels)?.into_iter().try_for_each(&mut *callback)?;
    }
    Ok(())
}

/// Reads a frame, which consists of its length, the checksum and the data. Returns `None` at the end.
fn read_frame(r: &mut impl Read) -> Result<Option<Vec<u8>>> {
    let mut size = 0u64;
    for i in 0.. {
        let mut b = [0];
        match r.read_exact(&mut b) {
            Err(e) if e.kind() == ErrorKind::UnexpectedEof && i == 0 => return Ok(None),
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => bail!("unexpected EOF"),
            result => result?,
        }
        if i == 9 && b[0] > 1 {
            bail!("binary: varint overflows a 64-bit integer");
        }
        size |= u64::from(b[0] & 0x7f) << (7 * i);
        if b[0] < 0x80 {
            break;
        }
    }
    if size > CHUNKED_READ_LIMIT {
        bail!("chunkedReader: message size exceeded the limit {CHUNKED_READ_LIMIT} bytes; got: {size} bytes");
    }
    let mut sum = [0; 4];
    r.read_exact(&mut sum)?;
    // The memory is allocated while the data arrives.
    let mut data = Vec::new();
    r.take(size).read_to_end(&mut data)?;
    if (data.len() as u64) < size {
        bail!("unexpected EOF");
    }
    if crc32c(&data) != u32::from_be_bytes(sum) {
        bail!("chunkedReader: corrupted frame; checksum mismatch");
    }
    Ok(Some(data))
}

fn process_stream_response(body: impl Read, callback: &mut StreamCallback<'_>) -> Result<()> {
    let mut body = BufReader::new(body);
    while let Some(frame) = read_frame(&mut body)? {
        for series in ChunkedReadResponse::unmarshal(&frame)?.chunked_series {
            let (mut samples, mut histograms) = (Vec::new(), Vec::new());
            for chunk in &series.chunks {
                match chunk.encoding {
                    // Senders before native histograms support (Prometheus < 2.40) do not set the encoding at all.
                    Chunk::XOR | Chunk::UNKNOWN => samples.extend(parse_samples(&chunk.data)?),
                    Chunk::HISTOGRAM | Chunk::FLOAT_HISTOGRAM => {
                        histograms.extend(parse_histograms(chunk.encoding, &chunk.data)?);
                    }
                    encoding => bail!("unsupported chunk encoding {:?}", Chunk::encoding_name(encoding)),
                }
            }
            // The requested time range may contain chunks of both types, see `process_response`.
            if !samples.is_empty() {
                callback(convert_samples(samples, &series.labels))?;
            }
            convert_histograms(&histograms, &series.labels)?.into_iter().try_for_each(&mut *callback)?;
        }
    }
    Ok(())
}

fn parse_samples(chunk: &[u8]) -> Result<Vec<Sample>> {
    let mut it = ChunkIter::new(XOR, chunk).context("error read chunk")?;
    let mut samples = Vec::new();
    while it.next()?.is_some() {
        samples.push(Sample { timestamp: it.timestamp(), value: it.value() });
    }
    Ok(samples)
}

fn parse_histograms(encoding: i32, chunk: &[u8]) -> Result<Vec<HistogramSample>> {
    let chunk_encoding = match encoding {
        Chunk::HISTOGRAM => HISTOGRAM,
        Chunk::FLOAT_HISTOGRAM => FLOAT_HISTOGRAM,
        _ => bail!("unsupported histogram chunk encoding {:?}", Chunk::encoding_name(encoding)),
    };
    let mut it = ChunkIter::new(chunk_encoding, chunk).context("error read chunk")?;
    let mut samples = Vec::new();
    while let Some(value_type) = it.next().context("error iterate over chunks")? {
        if value_type == ValueType::Histogram {
            let histogram = it.float_histogram().context("error iterate over chunks")?;
            samples.push(HistogramSample { timestamp: it.timestamp(), histogram });
        }
    }
    Ok(samples)
}

#[cfg(test)]
mod tests;
