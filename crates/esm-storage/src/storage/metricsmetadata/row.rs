//! Metadata rows and their marshaling.
use anyhow::{Context, Result, ensure};
use esm_encoding::encoding;

/// A metadata record of a metric family.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub metric_family_name: Vec<u8>,
    pub help: Vec<u8>,
    pub unit: Vec<u8>,
    pub account_id: u32,
    pub project_id: u32,
    /// `prompb.MetricType`; zero means unknown.
    pub metric_type: u32,
}

fn marshal_bytes_fast(dst: &mut Vec<u8>, s: &[u8]) -> Result<()> {
    let len = u16::try_from(s.len()).with_context(|| format!("size of s: {} cannot exceed max uint16", s.len()))?;
    encoding::marshal_uint16(dst, len);
    dst.extend_from_slice(s);
    Ok(())
}

fn unmarshal_bytes_fast<'a>(src: &mut &'a [u8]) -> Result<&'a [u8]> {
    ensure!(src.len() >= 2, "string size too short; got {} bytes; want 2 bytes", src.len());
    let size = usize::from(encoding::unmarshal_uint16(src));
    let data = &src[2..];
    ensure!(data.len() >= size, "string data too short; got {} bytes; want {size} bytes", data.len());
    let (value, tail) = data.split_at(size);
    *src = tail;
    Ok(value)
}

impl Row {
    /// Appends marshaled row to `dst`.
    pub fn marshal_to(&self, dst: &mut Vec<u8>) -> Result<()> {
        // tenant information, type and 2 bytes per string
        dst.reserve(18 + self.metric_family_name.len() + self.help.len() + self.unit.len());
        encoding::marshal_uint32(dst, self.account_id);
        encoding::marshal_uint32(dst, self.project_id);
        encoding::marshal_uint32(dst, self.metric_type);
        marshal_bytes_fast(dst, &self.metric_family_name).context("cannot marshal MetricFamilyName")?;
        marshal_bytes_fast(dst, &self.help).context("cannot marshal Help")?;
        marshal_bytes_fast(dst, &self.unit).context("cannot marshal Unit")
    }

    /// Unmarshals a row from `data` and returns it with the rest of `data`.
    pub fn unmarshal(data: &[u8]) -> Result<(Self, &[u8])> {
        ensure!(
            data.len() >= 18,
            "data too short for unmarshaling metadata; got {} bytes; want at least 18 bytes",
            data.len()
        );
        let mut tail = &data[12..];
        let row = Self {
            account_id: encoding::unmarshal_uint32(data),
            project_id: encoding::unmarshal_uint32(&data[4..]),
            metric_type: encoding::unmarshal_uint32(&data[8..]),
            metric_family_name: unmarshal_bytes_fast(&mut tail)
                .context("cannot unmarshal metric family name")?
                .to_vec(),
            help: unmarshal_bytes_fast(&mut tail).context("cannot unmarshal help")?.to_vec(),
            unit: unmarshal_bytes_fast(&mut tail).context("cannot unmarshal unit")?.to_vec(),
        };
        Ok((row, tail))
    }

    /// Returns true if non-empty fields of `new_row` have the same values in `self`.
    pub(super) fn matches_non_empty_row(&self, new_row: &Self) -> bool {
        (new_row.unit.is_empty() || self.unit == new_row.unit)
            && (new_row.help.is_empty() || self.help == new_row.help)
            && (new_row.metric_type == 0 || self.metric_type == new_row.metric_type)
    }

    /// Returns `new_row` with empty fields taken from `self`.
    ///
    /// Due to streaming nature of prometheus metadata it's possible that Help, Unit or Type
    /// are processed in separate rows.
    pub(super) fn merge(&self, new_row: &Self) -> Self {
        let choose = |new: &Vec<u8>, old: &Vec<u8>| if new.is_empty() { old.clone() } else { new.clone() };
        Self {
            metric_family_name: new_row.metric_family_name.clone(),
            help: choose(&new_row.help, &self.help),
            unit: choose(&new_row.unit, &self.unit),
            metric_type: if new_row.metric_type == 0 { self.metric_type } else { new_row.metric_type },
            ..*new_row
        }
    }
}

impl std::fmt::Display for Row {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::storage::quote::quote_bytes;
        write!(
            f,
            "AccountID: {}, ProjectID: {}, Type: {}, MetricFamilyName: {}, Help: {}, Unit: {}",
            self.account_id,
            self.project_id,
            self.metric_type,
            quote_bytes(&self.metric_family_name),
            quote_bytes(&self.help),
            quote_bytes(&self.unit)
        )
    }
}

/// Appends up to `max_rows` rows from `src` to `dst`, and leaves the rest in `src`.
///
/// `src` starts with the broken row on error.
pub fn unmarshal_rows(dst: &mut Vec<Row>, src: &mut &[u8], max_rows: usize) -> Result<()> {
    for _ in 0..max_rows {
        if src.is_empty() {
            break;
        }
        let (row, tail) = Row::unmarshal(src)?;
        dst.push(row);
        *src = tail;
    }
    Ok(())
}
