//! `app/vmalert/remotewrite`: writes the results of rules and the state of alerts to a remote storage.
mod client;
mod debug_client;
mod flags;
mod init;
#[cfg(test)]
mod tests;

use anyhow::Result;
use esm_protocol::prompb::{self, Sample, WriteRequest};

use crate::datasource::Label;

pub use client::{Client, Config, dropped_rows};
pub use debug_client::DebugClient;
pub use init::{init, init_secret_flags};

/// A series with its samples, whose timestamps are in milliseconds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TimeSeries {
    pub labels: Vec<Label>,
    pub samples: Vec<Sample>,
}

/// Go's `RWClient`.
pub trait RemoteWriter: Send + Sync {
    /// Writes the series to the remote storage, possibly later.
    fn push(&self, s: TimeSeries) -> Result<()>;

    /// Stops the client for good.
    fn close(&self) -> Result<()>;
}

/// The protobuf message with the series.
fn marshal(series: &[TimeSeries]) -> Vec<u8> {
    let mut request = WriteRequest::default();
    for s in series {
        let labels: Vec<prompb::Label> = s.labels.iter().map(|l| prompb::Label::new(&l.name, &l.value)).collect();
        request.push_series(&labels, &s.samples);
    }
    let mut data = Vec::new();
    request.marshal_protobuf(&mut data);
    data
}
