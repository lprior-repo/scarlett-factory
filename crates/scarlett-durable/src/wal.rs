//! Append-only write-ahead log (WAL) for durable state.
//!
//! A WAL is a directory of segment files. Each segment is a sequence of
//! CRC-protected frames appended at the tail. Writers append frames and
//! fsync before acknowledging; readers replay the log from the first
//! segment, stopping at the first torn or corrupt frame. On open, the
//! last segment is recovered by truncating any torn tail so appends can
//! resume at the next log sequence number (LSN).

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

/// Segment file prefix; segment files are named `wal-<start_lsn:020>.log`.
const SEGMENT_PREFIX: &str = "wal-";
const SEGMENT_SUFFIX: &str = ".log";

/// Segment header magic, followed by a version word and the start LSN.
const HEADER_MAGIC: [u8; 8] = *b"SCARWAL1";
const HEADER_VERSION: u32 = 1;
const HEADER_LEN: usize = 8 + 4 + 8;

/// Frame magic marking the start of a record frame.
const FRAME_MAGIC: u32 = 0x4C4F47A1; // "LOG!" little-endian

/// Frame header: magic, payload length, CRC32 of the payload.
const FRAME_HEADER_LEN: usize = 12;
/// Minimum payload: the LSN word.
const FRAME_PAYLOAD_MIN: usize = 8;

/// Errors reported by the WAL.
#[derive(Debug, thiserror::Error)]
pub enum WalError {
    /// Underlying file system error.
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    /// Segment header is missing or malformed.
    #[error("bad segment header: {0}")]
    BadHeader(String),
    /// Frame magic mismatch at offset {0:#x}.
    #[error("bad frame magic at offset {0:#x}")]
    BadMagic(u64),
    /// Frame extends past end of file (torn write).
    #[error("truncated frame at offset {0:#x}")]
    Truncated(u64),
    /// Payload CRC32 mismatch at offset {0:#x}.
    #[error("bad crc32 at offset {0:#x}")]
    BadCrc(u64),
    /// Payload too short to hold an LSN.
    #[error("short frame payload at offset {0:#x}")]
    ShortPayload(u64),
}

pub type Result<T> = std::result::Result<T, WalError>;

/// A single WAL record: a log sequence number and its payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalRecord {
    pub lsn: u64,
    pub data: Vec<u8>,
}

impl WalRecord {
    pub fn new(lsn: u64, data: Vec<u8>) -> Self {
        Self { lsn, data }
    }
}

/// CRC-32 (IEEE 802.3) over `data`, used to detect torn or corrupt frames.
fn crc32_ieee(data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut crc = i as u32;
            let mut j = 0;
            while j < 8 {
                crc = if crc & 1 != 0 { 0xEDB88320 ^ (crc >> 1) } else { crc >> 1 };
                j += 1;
            }
            table[i] = crc;
            i += 1;
        }
        table
    };
    let mut crc = 0xFFFF_FFFF;
    for &byte in data {
        crc = TABLE[((crc ^ byte as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

/// Encode one record as a frame: header + LSN + payload.
fn encode_frame(record: &WalRecord) -> Vec<u8> {
    let mut payload = Vec::with_capacity(8 + record.data.len());
    payload.extend_from_slice(&record.lsn.to_le_bytes());
    payload.extend_from_slice(&record.data);
    let mut frame = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
    frame.extend_from_slice(&FRAME_MAGIC.to_le_bytes());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(&crc32_ieee(&payload).to_le_bytes());
    frame.extend_from_slice(&payload);
    frame
}

/// Decode the frame at `buf[pos..]`. Returns the record and the offset of
/// the next frame, or an error describing why the tail is torn.
fn decode_frame(buf: &[u8], pos: usize) -> Result<(WalRecord, usize)> {
    if buf.len() - pos < FRAME_HEADER_LEN {
        return Err(WalError::Truncated(pos as u64));
    }
    let magic = u32::from_le_bytes(buf[pos..pos + 4].try_into().unwrap());
    if magic != FRAME_MAGIC {
        return Err(WalError::BadMagic(pos as u64));
    }
    let len = u32::from_le_bytes(buf[pos + 4..pos + 8].try_into().unwrap()) as usize;
    let crc = u32::from_le_bytes(buf[pos + 8..pos + 12].try_into().unwrap());
    let end = pos + FRAME_HEADER_LEN + len;
    if len < FRAME_PAYLOAD_MIN || buf.len() < end {
        return Err(WalError::Truncated(pos as u64));
    }
    let payload = &buf[pos + FRAME_HEADER_LEN..end];
    if crc32_ieee(payload) != crc {
        return Err(WalError::BadCrc(pos as u64));
    }
    let lsn = u64::from_le_bytes(payload[..8].try_into().unwrap());
    Ok((WalRecord::new(lsn, payload[8..].to_vec()), end))
}

fn segment_path(dir: &Path, start_lsn: u64) -> PathBuf {
    dir.join(format!("{SEGMENT_PREFIX}{start_lsn:020}{SEGMENT_SUFFIX}"))
}

fn parse_segment_start(name: &str) -> Option<u64> {
    let stem = name.strip_prefix(SEGMENT_PREFIX)?.strip_suffix(SEGMENT_SUFFIX)?;
    stem.parse::<u64>().ok()
}

/// List segment files in `dir`, ordered by start LSN.
fn list_segments(dir: &Path) -> Result<Vec<(u64, PathBuf)>> {
    let mut segments = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if let Some(start) = parse_segment_start(&name) {
            segments.push((start, entry.path()));
        }
    }
    segments.sort_by_key(|(start, _)| *start);
    Ok(segments)
}

/// Read and validate a segment header; returns the start LSN.
fn read_header(file: &mut File) -> Result<u64> {
    let mut header = [0u8; HEADER_LEN];
    file.read_exact(&mut header).map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            WalError::BadHeader("short header".into())
        } else {
            WalError::Io(e)
        }
    })?;
    if header[..8] != HEADER_MAGIC {
        return Err(WalError::BadHeader("bad magic".into()));
    }
    let version = u32::from_le_bytes(header[8..12].try_into().unwrap());
    if version != HEADER_VERSION {
        return Err(WalError::BadHeader(format!("unsupported version {version}")));
    }
    Ok(u64::from_le_bytes(header[12..20].try_into().unwrap()))
}

/// Scan a segment file from `HEADER_LEN` to the last valid frame.
/// Returns `(last_valid_end, next_lsn)` where `next_lsn` is one past the
/// last valid record, or the header start LSN when no valid frames exist.
fn scan_valid_tail(path: &Path) -> Result<(u64, u64)> {
    let mut file = File::open(path)?;
    let start_lsn = read_header(&mut file)?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    let mut pos = HEADER_LEN;
    let mut last_valid_end = HEADER_LEN as u64;
    let mut next_lsn = start_lsn;
    while pos < buf.len() {
        match decode_frame(&buf, pos) {
            Ok((record, end)) => {
                last_valid_end = end as u64;
                next_lsn = record.lsn + 1;
                pos = end;
            }
            Err(_) => break,
        }
    }
    Ok((last_valid_end, next_lsn))
}

/// Truncate `path` to `len` bytes, removing any torn tail.
fn truncate_to(path: &Path, len: u64) -> Result<()> {
    let file = OpenOptions::new().write(true).open(path)?;
    file.set_len(len)?;
    file.sync_all()?;
    Ok(())
}

/// A directory of WAL segments.
pub struct Wal {
    dir: PathBuf,
    next_lsn: u64,
}

impl Wal {
    /// Create or recover a WAL in `dir`. On recovery the last segment's
    /// torn tail (if any) is truncated so appends resume cleanly.
    pub fn open(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let segments = list_segments(dir)?;
        let mut wal = Self { dir: dir.to_path_buf(), next_lsn: 1 };
        if let Some((start, path)) = segments.last() {
            let (valid_end, next_lsn) = scan_valid_tail(&path)?;
            let file_len = fs::metadata(&path)?.len();
            if file_len > valid_end {
                truncate_to(&path, valid_end)?;
            }
            wal.next_lsn = next_lsn;
            let _ = start;
        }
        Ok(wal)
    }

    /// Open the append writer for the current tail segment.
    pub fn writer(&self) -> Result<WalWriter> {
        WalWriter::open(&self.dir, self.next_lsn)
    }

    /// Open a replay reader over all segments, oldest first.
    pub fn reader(&self) -> Result<WalReader> {
        WalReader::open(&self.dir)
    }

    /// The LSN the next appended record will receive.
    pub fn next_lsn(&self) -> u64 {
        self.next_lsn
    }
}

/// Append-only writer. Each `append` writes a frame, flushes, and fsyncs
/// before returning, so a returned record survives a crash.
pub struct WalWriter {
    file: BufWriter<File>,
    next_lsn: u64,
}

impl WalWriter {
    fn open(dir: &Path, next_lsn: u64) -> Result<Self> {
        let path = segment_path(dir, next_lsn);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        if file.metadata()?.len() == 0 {
            let mut header = Vec::with_capacity(HEADER_LEN);
            header.extend_from_slice(&HEADER_MAGIC);
            header.extend_from_slice(&HEADER_VERSION.to_le_bytes());
            header.extend_from_slice(&next_lsn.to_le_bytes());
            file.write_all(&header)?;
            file.sync_all()?;
        }
        Ok(Self { file: BufWriter::new(file), next_lsn })
    }

    /// Append one record, fsync, and return it with its assigned LSN.
    pub fn append(&mut self, data: &[u8]) -> Result<WalRecord> {
        let record = WalRecord::new(self.next_lsn, data.to_vec());
        self.file.write_all(&encode_frame(&record))?;
        self.file.flush()?;
        self.file.get_ref().sync_all()?;
        self.next_lsn += 1;
        Ok(record)
    }

    /// Append a batch of records with a single fsync.
    pub fn append_batch(&mut self, records: &[WalRecord]) -> Result<()> {
        for record in records {
            self.file.write_all(&encode_frame(record))?;
        }
        self.file.flush()?;
        self.file.get_ref().sync_all()?;
        self.next_lsn = records.last().map(|r| r.lsn + 1).unwrap_or(self.next_lsn);
        Ok(())
    }

    /// Flush and fsync pending buffered frames.
    pub fn sync(&mut self) -> Result<()> {
        self.file.flush()?;
        self.file.get_ref().sync_all()?;
        Ok(())
    }
}

/// Sequential replay reader. Yields records from the first segment to the
/// last, stopping at the first torn or corrupt frame (the log tail).
pub struct WalReader {
    segments: Vec<(u64, PathBuf)>,
    segment_idx: usize,
    buf: Vec<u8>,
    pos: usize,
}

impl WalReader {
    pub fn open(dir: &Path) -> Result<Self> {
        let segments = list_segments(dir)?;
        let mut reader = Self { segments, segment_idx: 0, buf: Vec::new(), pos: HEADER_LEN };
        reader.load_segment()?;
        Ok(reader)
    }

    fn load_segment(&mut self) -> Result<()> {
        self.buf.clear();
        self.pos = HEADER_LEN;
        if let Some((_, path)) = self.segments.get(self.segment_idx) {
            let mut file = File::open(path)?;
            file.read_to_end(&mut self.buf)?;
            if self.buf.len() < HEADER_LEN || self.buf[..8] != HEADER_MAGIC
                || u32::from_le_bytes(self.buf[8..12].try_into().unwrap()) != HEADER_VERSION
            {
                return Err(WalError::BadHeader("bad segment header".into()));
            }
        }
        Ok(())
    }

    /// Read the next valid record, or `None` at the end of the log or at a
    /// torn/corrupt tail.
    pub fn next(&mut self) -> Result<Option<WalRecord>> {
        loop {
            if self.pos >= self.buf.len() {
                self.segment_idx += 1;
                if self.segment_idx >= self.segments.len() {
                    return Ok(None);
                }
                self.load_segment()?;
                continue;
            }
            match decode_frame(&self.buf, self.pos) {
                Ok((record, end)) => {
                    self.pos = end;
                    return Ok(Some(record));
                }
                Err(_) => return Ok(None),
            }
        }
    }

    /// Replay every valid record in the log, oldest first.
    pub fn replay_all(&mut self) -> Result<Vec<WalRecord>> {
        let mut records = Vec::new();
        while let Some(record) = self.next()? {
            records.push(record);
        }
        Ok(records)
    }
}

#[cfg(test)]
mod tests;
