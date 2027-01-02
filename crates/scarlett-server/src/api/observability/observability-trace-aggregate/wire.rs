use super::sql::{BYTE_CAP, DbFailure};
use super::validate::Plan;
use chrono::{DateTime, SecondsFormat};
use sqlx::Row;
use sqlx::postgres::PgRow;
use std::io::{self, Write};

pub(super) struct Body {
    buf: Vec<u8>,
    first: bool,
    dimensions: Vec<(String, String)>,
    measures: Vec<(String, String)>,
    interval: bool,
    cost: bool,
}

impl Body {
    pub(super) fn new(plan: &Plan) -> Self {
        Self {
            buf: b"{\"rows\":[".to_vec(),
            first: true,
            dimensions: plan
                .dims
                .iter()
                .enumerate()
                .map(|(i, dim)| (format!("d{i}"), dim.display()))
                .collect(),
            measures: plan
                .measure_names
                .iter()
                .enumerate()
                .map(|(i, name)| (format!("m{i}"), name.clone()))
                .collect(),
            interval: plan.width_s.is_some(),
            cost: plan.has_cost(),
        }
    }

    pub(super) fn push(&mut self, row: &PgRow) -> Result<(), DbFailure> {
        let mut out = Capped(&mut self.buf);
        if !self.first {
            out.bytes(b",")?;
        }
        self.first = false;
        out.bytes(b"{")?;
        if !self.dimensions.is_empty() {
            out.bytes(b"\"dimensions\":{")?;
            for (i, (column, name)) in self.dimensions.iter().enumerate() {
                out.member(i, name)?;
                out.json(&row.try_get::<Option<&str>, _>(column.as_str())?)?;
            }
            out.bytes(b"},")?;
        }
        if self.interval {
            let seconds = row.try_get::<i64, _>("bucket")?;
            let bucket = DateTime::from_timestamp(seconds, 0).ok_or_else(|| {
                DbFailure::Other("Aggregate bucket outside supported date range".into())
            })?;
            out.bytes(b"\"bucket\":")?;
            out.json(&bucket.to_rfc3339_opts(SecondsFormat::Millis, true))?;
            out.bytes(b",")?;
        }
        out.bytes(b"\"measures\":{")?;
        let mut number = ryu_js::Buffer::new();
        for (i, (column, name)) in self.measures.iter().enumerate() {
            out.member(i, name)?;
            out.number(&mut number, row.try_get(column.as_str())?)?;
        }
        out.bytes(b"}")?;
        if self.cost {
            out.bytes(b",\"cost\":{\"coverage\":")?;
            out.number(&mut number, row.try_get("cost_coverage")?)?;
            out.bytes(b",\"unit\":")?;
            out.json(&row.try_get::<Option<&str>, _>("cost_unit")?)?;
            out.bytes(b"}")?;
        }
        out.bytes(b"}")
    }

    pub(super) fn finish(mut self, truncated: bool) -> Result<Vec<u8>, DbFailure> {
        Capped(&mut self.buf).bytes(if truncated {
            b"],\"truncated\":true}"
        } else {
            b"],\"truncated\":false}"
        })?;
        Ok(self.buf)
    }
}

struct Capped<'a>(&'a mut Vec<u8>);

impl Capped<'_> {
    fn bytes(&mut self, value: &[u8]) -> Result<(), DbFailure> {
        self.write_all(value).map_err(|_| DbFailure::Resource)
    }

    fn json<T: serde::Serialize>(&mut self, value: &T) -> Result<(), DbFailure> {
        let mut buffered = io::BufWriter::with_capacity(8192, &mut *self);
        serde_json::to_writer(&mut buffered, value).map_err(|error| {
            if error.io_error_kind() == Some(io::ErrorKind::FileTooLarge) {
                DbFailure::Resource
            } else {
                DbFailure::Other(error.to_string())
            }
        })?;
        buffered.flush().map_err(|error| {
            if error.kind() == io::ErrorKind::FileTooLarge {
                DbFailure::Resource
            } else {
                DbFailure::Other(error.to_string())
            }
        })
    }

    fn number(&mut self, buffer: &mut ryu_js::Buffer, value: Option<f64>) -> Result<(), DbFailure> {
        match value {
            Some(value) if value.is_finite() => self.bytes(buffer.format_finite(value).as_bytes()),
            _ => self.bytes(b"null"),
        }
    }

    fn member(&mut self, index: usize, name: &str) -> Result<(), DbFailure> {
        if index != 0 {
            self.bytes(b",")?;
        }
        self.json(&name)?;
        self.bytes(b":")
    }
}

impl Write for Capped<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > BYTE_CAP - self.0.len() {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
