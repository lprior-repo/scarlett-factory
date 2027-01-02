use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

const SEGMENT_PREFIX: &str = "wal-";
const SEGMENT_SUFFIX: &str = ".log";

const HEADER_MAGIC: [u8; 8] = *b"SCARWAL1";
const HEADER_VERSION: u32 = 1;
const HEADER_LEN: usize = 20;

const _: () = assert!(HEADER_LEN == 8 + 4 + 8);
const _: () = assert!(HEADER_MAGIC.len() == 8);

const FRAME_MAGIC: u32 = 0x4C4F47A1;
const FRAME_HEADER_LEN: usize = 12;
const FRAME_PAYLOAD_MIN: usize = 8;

const _: () = assert!(FRAME_HEADER_LEN == 4 + 4 + 4);
const _: () = assert!(FRAME_PAYLOAD_MIN == 8);

const MAX_U32_USIZE: usize = 0xFFFF_FFFF;
const _: () = assert!(MAX_U32_USIZE == 4294967295);

#[derive(Debug, thiserror::Error)]
pub enum WalError {
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("bad segment header: {0}")]
    BadHeader(String),
    #[error("bad frame magic at offset {0:#x}")]
    BadMagic(u64),
    #[error("truncated frame at offset {0:#x}")]
    Truncated(u64),
    #[error("bad crc32 at offset {0:#x}")]
    BadCrc(u64),
    #[error("short frame payload at offset {0:#x}")]
    ShortPayload(u64),
    #[error("overflow: {0}")]
    Overflow(String),
}

pub type Result<T> = std::result::Result<T, WalError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalRecord {
    pub lsn: u64,
    pub data: Vec<u8>,
}

impl WalRecord {
    pub fn new(lsn: u64, data: Vec<u8>) -> Self {
        assert!(data.len() <= MAX_U32_USIZE);
        assert!(data.len() <= usize::MAX - FRAME_PAYLOAD_MIN);
        assert!(data.len() + FRAME_PAYLOAD_MIN <= MAX_U32_USIZE);
        Self { lsn, data }
    }

    fn payload_fits(data_len: usize) -> Result<usize> {
        let payload_len = data_len
            .checked_add(FRAME_PAYLOAD_MIN)
            .ok_or_else(|| WalError::Overflow("frame payload length overflow".to_string()))?;
        if data_len > MAX_U32_USIZE || payload_len > MAX_U32_USIZE {
            return Err(WalError::Overflow("frame payload exceeds u32".to_string()));
        }
        Ok(payload_len)
    }
}

fn checked_add_usize(a: usize, b: usize) -> Result<usize> {
    a.checked_add(b)
        .ok_or_else(|| WalError::Overflow("usize add overflow".to_string()))
}

fn checked_add_u64(a: u64, b: u64) -> Result<u64> {
    a.checked_add(b)
        .ok_or_else(|| WalError::Overflow("u64 add overflow".to_string()))
}

fn usize_to_u64(v: usize) -> Result<u64> {
    u64::try_from(v).map_err(|_| WalError::Overflow("usize to u64 overflow".to_string()))
}

fn u32_to_usize(v: u32) -> Result<usize> {
    usize::try_from(v).map_err(|_| WalError::Overflow("u32 to usize overflow".to_string()))
}

fn get_slice(buf: &[u8], start: usize, len: usize) -> Result<&[u8]> {
    assert!(start <= buf.len());
    let end = checked_add_usize(start, len)?;
    let offset = u64::try_from(start).map_err(|_| WalError::Truncated(u64::MAX))?;
    buf.get(start..end).ok_or(WalError::Truncated(offset))
}

fn le_u32(buf: &[u8], pos: usize) -> Result<u32> {
    assert!(pos <= buf.len());
    let slice = get_slice(buf, pos, 4)?;
    let mut arr = [0u8; 4];
    arr.copy_from_slice(slice);
    Ok(u32::from_le_bytes(arr))
}

fn le_u64(buf: &[u8], pos: usize) -> Result<u64> {
    assert!(pos <= buf.len());
    let slice = get_slice(buf, pos, 8)?;
    let mut arr = [0u8; 8];
    arr.copy_from_slice(slice);
    Ok(u64::from_le_bytes(arr))
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut table = [0u32; 256];
    for (slot, i) in table.iter_mut().zip(0..=u8::MAX) {
        let mut crc = u32::from(i);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB88320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
        *slot = crc;
    }
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        let [low, ..] = crc.to_le_bytes();
        let low_byte = low ^ byte;
        match table.get(usize::from(low_byte)) {
            Some(&entry) => crc = entry ^ (crc >> 8),
            None => return crc ^ 0xFFFF_FFFF,
        }
    }
    crc ^ 0xFFFF_FFFF
}

fn encode_frame(record: &WalRecord) -> Result<Vec<u8>> {
    let payload_len = WalRecord::payload_fits(record.data.len())?;
    let mut payload = Vec::with_capacity(payload_len);
    payload.extend(record.lsn.to_le_bytes());
    payload.extend(record.data.iter().copied());
    let frame_len = checked_add_usize(FRAME_HEADER_LEN, payload_len)?;
    let mut frame = Vec::with_capacity(frame_len);
    let crc = crc32_ieee(&payload);
    let payload_len_u32 = u32::try_from(payload_len)
        .map_err(|_| WalError::Overflow("frame payload exceeds u32".to_string()))?;
    frame.extend(FRAME_MAGIC.to_le_bytes());
    frame.extend(payload_len_u32.to_le_bytes());
    frame.extend(crc.to_le_bytes());
    frame.append(&mut payload);
    Ok(frame)
}

fn decode_frame(buf: &[u8], pos: usize) -> Result<(WalRecord, usize)> {
    assert!(pos <= buf.len());
    if buf.len() - pos < FRAME_HEADER_LEN {
        return Err(WalError::Truncated(usize_to_u64(pos)?));
    }
    let magic = le_u32(buf, pos)?;
    if magic != FRAME_MAGIC {
        return Err(WalError::BadMagic(usize_to_u64(pos)?));
    }
    let len = u32_to_usize(le_u32(buf, pos + 4)?)?;
    let crc = le_u32(buf, pos + 8)?;
    let payload_pos = checked_add_usize(pos, FRAME_HEADER_LEN)?;
    let end = checked_add_usize(payload_pos, len)?;
    if len < FRAME_PAYLOAD_MIN || buf.len() < end {
        return Err(WalError::Truncated(usize_to_u64(pos)?));
    }
    let payload = get_slice(buf, payload_pos, len)?;
    if crc32_ieee(payload) != crc {
        return Err(WalError::BadCrc(usize_to_u64(pos)?));
    }
    let lsn = le_u64(payload, 0)?;
    let data = match payload.get(FRAME_PAYLOAD_MIN..) {
        Some(slice) => slice.iter().copied().collect(),
        None => return Err(WalError::ShortPayload(usize_to_u64(pos)?)),
    };
    Ok((WalRecord::new(lsn, data), end))
}

fn segment_path(dir: &Path, start_lsn: u64) -> PathBuf {
    dir.join(format!("{SEGMENT_PREFIX}{start_lsn:020}{SEGMENT_SUFFIX}"))
}

fn parse_segment_start(name: &str) -> Option<u64> {
    let stem = name
        .strip_prefix(SEGMENT_PREFIX)?
        .strip_suffix(SEGMENT_SUFFIX)?;
    match stem.parse::<u64>() {
        Ok(start) => Some(start),
        Err(_) => None,
    }
}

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

fn validate_header(buf: &[u8]) -> Result<u64> {
    if buf.len() < HEADER_LEN {
        return Err(WalError::BadHeader("short segment header".into()));
    }
    let magic = get_slice(buf, 0, 8)?;
    if magic != HEADER_MAGIC {
        return Err(WalError::BadHeader("bad segment header".into()));
    }
    let version = le_u32(buf, 8)?;
    if version != HEADER_VERSION {
        return Err(WalError::BadHeader("bad segment header".into()));
    }
    le_u64(buf, 12)
}

fn scan_valid_tail(path: &Path) -> Result<(u64, u64)> {
    let mut file = File::open(path)?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    let start_lsn = validate_header(&buf)?;
    let mut pos = HEADER_LEN;
    let mut last_valid_end = usize_to_u64(HEADER_LEN)?;
    let mut next_lsn = start_lsn;
    assert!(next_lsn >= 1);
    for _ in 0..=buf.len() {
        if pos >= buf.len() {
            break;
        }
        assert!(pos >= HEADER_LEN);
        match decode_frame(&buf, pos) {
            Ok((record, end)) => {
                assert!(record.lsn >= next_lsn);
                assert!(record.lsn < u64::MAX);
                last_valid_end = usize_to_u64(end)?;
                next_lsn = checked_add_u64(record.lsn, 1)?;
                pos = end;
            }
            Err(_) => break,
        }
    }
    Ok((last_valid_end, next_lsn))
}

fn truncate_to(path: &Path, len: u64) -> Result<()> {
    let file = OpenOptions::new().write(true).open(path)?;
    file.set_len(len)?;
    file.sync_all()?;
    assert!(file.metadata().is_ok_and(|metadata| metadata.len() == len));
    Ok(())
}

pub struct Wal {
    dir: PathBuf,
    next_lsn: u64,
}

impl Wal {
    pub fn open(dir: &Path) -> Result<Self> {
        fs::create_dir_all(dir)?;
        let segments = list_segments(dir)?;
        let mut wal = Self {
            dir: dir.to_path_buf(),
            next_lsn: 1,
        };
        if let Some((start, path)) = segments.last() {
            assert!(*start >= 1);
            let (valid_end, next_lsn) = scan_valid_tail(path)?;
            let file_len = fs::metadata(path)?.len();
            if file_len > valid_end {
                truncate_to(path, valid_end)?;
            }
            wal.next_lsn = next_lsn;
        }
        Ok(wal)
    }

    pub fn writer(&self) -> Result<WalWriter> {
        WalWriter::open(&self.dir, self.next_lsn)
    }

    pub fn reader(&self) -> Result<WalReader> {
        WalReader::open(&self.dir)
    }

    pub fn next_lsn(&self) -> u64 {
        self.next_lsn
    }
}

pub struct WalWriter {
    file: BufWriter<File>,
    next_lsn: u64,
}

impl WalWriter {
    fn open(dir: &Path, next_lsn: u64) -> Result<Self> {
        assert!(next_lsn >= 1);
        let path = segment_path(dir, next_lsn);
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        if file.metadata()?.len() == 0 {
            let mut header = Vec::with_capacity(HEADER_LEN);
            header.extend(HEADER_MAGIC);
            header.extend(HEADER_VERSION.to_le_bytes());
            header.extend(next_lsn.to_le_bytes());
            file.write_all(&header)?;
            file.sync_all()?;
        }
        Ok(Self {
            file: BufWriter::new(file),
            next_lsn,
        })
    }

    pub fn append(&mut self, data: &[u8]) -> Result<WalRecord> {
        assert!(self.next_lsn < u64::MAX);
        assert!(self.next_lsn >= 1);
        let record = WalRecord::new(self.next_lsn, data.iter().copied().collect());
        let frame = encode_frame(&record)?;
        self.file.write_all(&frame)?;
        self.file.flush()?;
        self.file.get_ref().sync_all()?;
        self.next_lsn = checked_add_u64(self.next_lsn, 1)?;
        Ok(record)
    }

    pub fn append_batch(&mut self, records: &[WalRecord]) -> Result<()> {
        assert!(self.next_lsn >= 1);
        let previous_next = self.next_lsn;
        assert!(
            records
                .first()
                .is_none_or(|record| record.lsn >= previous_next)
        );
        assert!(records.first().is_none_or(|record| record.lsn < u64::MAX));
        assert!(records.windows(2).all(|pair| pair[1].lsn > pair[0].lsn));
        for record in records {
            assert!(record.lsn >= 1);
            assert!(record.lsn < u64::MAX);
            let frame = encode_frame(record)?;
            self.file.write_all(&frame)?;
        }
        self.file.flush()?;
        self.file.get_ref().sync_all()?;
        if let Some(last) = records.last() {
            self.next_lsn = checked_add_u64(last.lsn, 1)?;
        }
        Ok(())
    }

    pub fn sync(&mut self) -> Result<()> {
        self.file.flush()?;
        self.file.get_ref().sync_all()?;
        Ok(())
    }
}

pub struct WalReader {
    segments: Vec<(u64, PathBuf)>,
    segment_idx: usize,
    buf: Vec<u8>,
    pos: usize,
}

impl WalReader {
    pub fn open(dir: &Path) -> Result<Self> {
        let segments = list_segments(dir)?;
        let mut reader = Self {
            segments,
            segment_idx: 0,
            buf: Vec::new(),
            pos: HEADER_LEN,
        };
        reader.load_segment()?;
        Ok(reader)
    }

    fn load_segment(&mut self) -> Result<()> {
        if self.segments.is_empty() {
            return Ok(());
        }
        assert!(self.segment_idx < self.segments.len());
        self.buf.clear();
        self.pos = HEADER_LEN;
        if let Some((_, path)) = self.segments.get(self.segment_idx) {
            let mut file = File::open(path)?;
            file.read_to_end(&mut self.buf)?;
            validate_header(&self.buf)?;
        }
        Ok(())
    }

    pub fn next_record(&mut self) -> Result<Option<WalRecord>> {
        if self.segments.is_empty() {
            return Ok(None);
        }
        for _ in 0..=self.segments.len() {
            if self.segment_idx >= self.segments.len() {
                return Ok(None);
            }
            assert!(self.segment_idx < self.segments.len());
            assert!(self.pos >= HEADER_LEN);
            assert!(self.pos <= self.buf.len());
            if self.pos < self.buf.len() {
                return self.read_record();
            }
            self.segment_idx += 1;
            if self.segment_idx >= self.segments.len() {
                return Ok(None);
            }
            self.load_segment()?;
        }
        Ok(None)
    }

    fn read_record(&mut self) -> Result<Option<WalRecord>> {
        assert!(self.pos >= HEADER_LEN);
        match decode_frame(&self.buf, self.pos) {
            Ok((record, end)) => {
                self.pos = end;
                Ok(Some(record))
            }
            Err(_) => Ok(None),
        }
    }

    pub fn replay_all(&mut self) -> Result<Vec<WalRecord>> {
        let mut records = Vec::new();
        while let Some(record) = self.next_record()? {
            records.push(record);
        }
        assert!(records.windows(2).all(|pair| pair[1].lsn > pair[0].lsn));
        Ok(records)
    }
}

#[cfg(test)]
mod tests;
