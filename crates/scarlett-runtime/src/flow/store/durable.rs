use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use scarlett_durable::wal::{Wal, WalError, WalReader, WalRecord, WalWriter};
use sha2::{Digest, Sha256};

const SNAPSHOT_FILE: &str = "snapshot.snap";
const SNAPSHOT_TMP: &str = "snapshot.snap.tmp";
const SNAPSHOT_MAGIC: &[u8; 9] = b"SCARSNAP1";
const SNAPSHOT_VERSION: u32 = 1;
const SNAPSHOT_HEADER_LEN: usize = 61;
const OP_PUT: u8 = 1;
const OP_DELETE: u8 = 2;
const OP_CLEAR: u8 = 3;

fn usize_to_u32(len: usize) -> Result<u32, DurableError> {
    u32::try_from(len).map_err(|_| DurableError::LengthOverflow("u32"))
}

fn usize_to_u64(len: usize) -> Result<u64, DurableError> {
    u64::try_from(len).map_err(|_| DurableError::LengthOverflow("u64"))
}

fn le_u32_at(data: &[u8], pos: usize) -> Option<(u32, usize)> {
    assert!(pos <= data.len());
    assert!(data.len() >= pos);
    let bytes = data.get(pos..pos.checked_add(4)?)?;
    let arr: &[u8; 4] = match bytes.try_into() {
        Ok(arr) => arr,
        Err(_) => return None,
    };
    let value = u32::from_le_bytes(*arr);
    let next = pos.checked_add(4)?;
    assert!(next > pos);
    assert!(next <= data.len());
    Some((value, next))
}

fn le_u64_at(data: &[u8], pos: usize) -> Option<(u64, usize)> {
    assert!(pos <= data.len());
    assert!(data.len() >= pos);
    let bytes = data.get(pos..pos.checked_add(8)?)?;
    let arr: &[u8; 8] = match bytes.try_into() {
        Ok(arr) => arr,
        Err(_) => return None,
    };
    let value = u64::from_le_bytes(*arr);
    let next = pos.checked_add(8)?;
    assert!(next > pos);
    assert!(next <= data.len());
    Some((value, next))
}

fn push_u32_le(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
    assert!(out.len() >= 4);
}

fn push_u64_le(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
    assert!(out.len() >= 8);
}

#[derive(Debug, thiserror::Error)]
pub enum DurableError {
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    #[error("wal error: {0}")]
    Wal(#[from] WalError),
    #[error("bad snapshot header: {0}")]
    BadSnapshotHeader(String),
    #[error("snapshot checksum mismatch")]
    BadSnapshotChecksum,
    #[error("bad snapshot state: {0}")]
    BadSnapshotState(String),
    #[error("bad record: {0}")]
    BadRecord(String),
    #[error("unknown op kind {0}")]
    UnknownOp(u8),
    #[error("length exceeds {0} range")]
    LengthOverflow(&'static str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DurableOp {
    Put { key: Vec<u8>, value: Vec<u8> },
    Delete { key: Vec<u8> },
    Clear,
}

impl DurableOp {
    fn encode(&self) -> Result<Vec<u8>, DurableError> {
        assert!(matches!(
            self,
            Self::Put { .. } | Self::Delete { .. } | Self::Clear
        ));
        let mut out = Vec::new();
        match self {
            Self::Put { key, value } => {
                out.push(OP_PUT);
                push_u32_le(&mut out, usize_to_u32(key.len())?);
                out.extend_from_slice(key);
                push_u32_le(&mut out, usize_to_u32(value.len())?);
                out.extend_from_slice(value);
            }
            Self::Delete { key } => {
                out.push(OP_DELETE);
                push_u32_le(&mut out, usize_to_u32(key.len())?);
                out.extend_from_slice(key);
            }
            Self::Clear => {
                assert!(OP_CLEAR == 3);
                assert!(OP_CLEAR != OP_PUT);
                out.push(OP_CLEAR);
            }
        }
        assert!(!out.is_empty());
        assert!(out.len() >= 1);
        Ok(out)
    }

    fn decode(data: &[u8]) -> Result<Self, DurableError> {
        let bad = |what: &str| DurableError::BadRecord(what.to_owned());
        if data.is_empty() {
            return Err(bad("empty payload"));
        }
        assert!(data.len() >= 1);
        assert!(data.get(0).is_some());
        let kind = *data.get(0).ok_or_else(|| bad("empty payload"))?;
        let mut pos = 1usize;
        match kind {
            OP_PUT => {
                let (key_len, next) =
                    le_u32_at(data, pos).ok_or_else(|| bad("short length prefix"))?;
                assert!(next > pos);
                assert!(next <= data.len());
                let key_end = next
                    .checked_add(key_len)
                    .ok_or_else(|| bad("short field"))?;
                assert!(key_end >= next);
                assert!(key_end <= data.len());
                let key = data
                    .get(next..key_end)
                    .ok_or_else(|| bad("short field"))?
                    .to_vec();
                let (value_len, next2) =
                    le_u32_at(data, key_end).ok_or_else(|| bad("short length prefix"))?;
                assert!(next2 > key_end);
                assert!(next2 <= data.len());
                let value_end = next2
                    .checked_add(value_len)
                    .ok_or_else(|| bad("short field"))?;
                assert!(value_end >= next2);
                assert!(value_end <= data.len());
                let value = data
                    .get(next2..value_end)
                    .ok_or_else(|| bad("short field"))?
                    .to_vec();
                assert!(key.len() == key_len);
                assert!(value.len() == value_len);
                Ok(Self::Put { key, value })
            }
            OP_DELETE => {
                let (key_len, next) =
                    le_u32_at(data, pos).ok_or_else(|| bad("short length prefix"))?;
                assert!(next > pos);
                assert!(next <= data.len());
                let key_end = next
                    .checked_add(key_len)
                    .ok_or_else(|| bad("short field"))?;
                assert!(key_end >= next);
                assert!(key_end <= data.len());
                let key = data
                    .get(next..key_end)
                    .ok_or_else(|| bad("short field"))?
                    .to_vec();
                assert!(key.len() == key_len);
                Ok(Self::Delete { key })
            }
            OP_CLEAR => {
                assert!(kind == OP_CLEAR);
                assert!(data.len() >= 1);
                Ok(Self::Clear)
            }
            other => Err(DurableError::UnknownOp(other)),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StateMachine {
    state: BTreeMap<Vec<u8>, Vec<u8>>,
    last_lsn: u64,
}

impl StateMachine {
    pub fn apply(&mut self, op: DurableOp, lsn: u64) {
        assert!(lsn >= 1);
        assert!(matches!(
            op,
            DurableOp::Put { .. } | DurableOp::Delete { .. } | DurableOp::Clear
        ));
        match op {
            DurableOp::Put { key, value } => {
                self.state.insert(key, value);
            }
            DurableOp::Delete { key } => {
                self.state.remove(&key);
            }
            DurableOp::Clear => {
                self.state.clear();
            }
        }
        self.last_lsn = lsn;
        assert!(self.last_lsn == lsn);
        assert!(self.last_lsn >= 1);
    }

    pub fn state(&self) -> &BTreeMap<Vec<u8>, Vec<u8>> {
        &self.state
    }

    pub fn last_lsn(&self) -> u64 {
        self.last_lsn
    }

    fn encode_state(&self) -> Result<Vec<u8>, DurableError> {
        let mut out = Vec::new();
        push_u32_le(&mut out, usize_to_u32(self.state.len())?);
        for (key, value) in &self.state {
            push_u32_le(&mut out, usize_to_u32(key.len())?);
            out.extend_from_slice(key);
            push_u32_le(&mut out, usize_to_u32(value.len())?);
            out.extend_from_slice(value);
        }
        assert!(out.len() >= 4);
        Ok(out)
    }

    fn decode_state(bytes: &[u8]) -> Result<Self, DurableError> {
        let bad = |what: &str| DurableError::BadSnapshotState(what.to_owned());
        if bytes.len() < 4 {
            return Err(bad("short state"));
        }
        assert!(bytes.len() >= 4);
        assert!(bytes.get(0..4).is_some());
        let (count, mut pos) = le_u32_at(bytes, 0).ok_or_else(|| bad("short state"))?;
        assert!(pos == 4);
        assert!(pos <= bytes.len());
        let mut state = BTreeMap::new();
        for _ in 0..count {
            assert!(pos <= bytes.len());
            assert!(pos >= 4);
            let (key_len, next) = le_u32_at(bytes, pos).ok_or_else(|| bad("short key length"))?;
            assert!(next > pos);
            assert!(next <= bytes.len());
            let key_end = next.checked_add(key_len).ok_or_else(|| bad("short key"))?;
            assert!(key_end >= next);
            assert!(key_end <= bytes.len());
            let key = bytes
                .get(next..key_end)
                .ok_or_else(|| bad("short key"))?
                .to_vec();
            assert!(key.len() == key_len);
            let (value_len, next2) =
                le_u32_at(bytes, key_end).ok_or_else(|| bad("short value length"))?;
            assert!(next2 > key_end);
            assert!(next2 <= bytes.len());
            let value_end = next2
                .checked_add(value_len)
                .ok_or_else(|| bad("short value"))?;
            assert!(value_end >= next2);
            assert!(value_end <= bytes.len());
            let value = bytes
                .get(next2..value_end)
                .ok_or_else(|| bad("short value"))?
                .to_vec();
            assert!(value.len() == value_len);
            state.insert(key, value);
            pos = value_end;
        }
        assert!(pos <= bytes.len());
        assert!(pos >= 4);
        Ok(Self { state, last_lsn: 0 })
    }
}

#[derive(Debug)]
struct Snapshot {
    lsn: u64,
    state: StateMachine,
}

impl Snapshot {
    fn write(dir: &Path, machine: &StateMachine) -> Result<(), DurableError> {
        let state_bytes = machine.encode_state()?;
        assert!(!state_bytes.is_empty() || machine.state().is_empty());
        assert!(state_bytes.len() >= 4);
        let mut hasher = Sha256::new();
        hasher.update(&state_bytes);
        let digest = hasher.finalize();
        assert!(digest.as_slice().len() == 32);
        assert!(digest.as_slice().len() >= 32);
        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(dir.join(SNAPSHOT_TMP))?;
        file.write_all(SNAPSHOT_MAGIC)?;
        file.write_all(&SNAPSHOT_VERSION.to_le_bytes())?;
        file.write_all(&machine.last_lsn().to_le_bytes())?;
        file.write_all(&usize_to_u64(state_bytes.len())?.to_le_bytes())?;
        file.write_all(&digest)?;
        file.write_all(&state_bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(dir.join(SNAPSHOT_TMP), dir.join(SNAPSHOT_FILE))?;
        let dir_file = File::open(dir)?;
        dir_file.sync_all()?;
        assert!(dir.join(SNAPSHOT_FILE).exists());
        assert!(dir.join(SNAPSHOT_TMP).exists() == false);
        Ok(())
    }

    fn load(dir: &Path) -> Result<Option<Snapshot>, DurableError> {
        let path = dir.join(SNAPSHOT_FILE);
        if !path.exists() {
            return Ok(None);
        }
        assert!(path.exists());
        assert!(path.is_file());
        let mut file = File::open(&path)?;
        let header = read_snapshot_header(&mut file)?;
        let parsed = parse_snapshot_header(&header)?;
        let state_bytes = read_snapshot_state(&mut file, parsed.state_len)?;
        verify_snapshot_checksum(&state_bytes, parsed.digest)?;
        let mut state = StateMachine::decode_state(&state_bytes)?;
        state.last_lsn = parsed.lsn;
        assert!(state.last_lsn == parsed.lsn);
        Ok(Some(Snapshot {
            lsn: parsed.lsn,
            state,
        }))
    }
}

struct ParsedSnapshotHeader<'a> {
    lsn: u64,
    state_len: usize,
    digest: &'a [u8],
}

fn short_header() -> DurableError {
    DurableError::BadSnapshotHeader("short header".into())
}

fn read_snapshot_header(file: &mut File) -> Result<[u8; SNAPSHOT_HEADER_LEN], DurableError> {
    let mut header = [0u8; SNAPSHOT_HEADER_LEN];
    file.read_exact(&mut header).map_err(|e| {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            short_header()
        } else {
            DurableError::Io(e)
        }
    })?;
    assert!(header.len() == SNAPSHOT_HEADER_LEN);
    assert!(header.len() >= 61);
    Ok(header)
}

fn parse_snapshot_header(
    header: &[u8; SNAPSHOT_HEADER_LEN],
) -> Result<ParsedSnapshotHeader<'_>, DurableError> {
    let magic = header.get(0..9).ok_or_else(short_header)?;
    let expected_magic = SNAPSHOT_MAGIC.as_slice();
    if magic != expected_magic {
        return Err(DurableError::BadSnapshotHeader("bad magic".into()));
    }
    assert!(magic.len() == 9);
    assert!(magic == expected_magic);
    assert!(header.len() >= 13);
    let (version, next) = le_u32_at(header, 9).ok_or_else(short_header)?;
    assert!(next == 13);
    assert!(next <= header.len());
    if version != SNAPSHOT_VERSION {
        return Err(DurableError::BadSnapshotHeader(format!(
            "unsupported version {version}"
        )));
    }
    assert!(version == SNAPSHOT_VERSION);
    assert!(version == 1);
    let (lsn, next2) = le_u64_at(header, 13).ok_or_else(short_header)?;
    assert!(next2 == 21);
    assert!(next2 <= header.len());
    let (state_len_u64, next3) = le_u64_at(header, 21).ok_or_else(short_header)?;
    assert!(next3 == 29);
    assert!(next3 <= header.len());
    let state_len = usize::try_from(state_len_u64)
        .map_err(|_| DurableError::BadSnapshotState("state length overflow".into()))?;
    let digest = header.get(29..61).ok_or_else(short_header)?;
    assert!(digest.len() == 32);
    assert!(digest.len() >= 32);
    Ok(ParsedSnapshotHeader {
        lsn,
        state_len,
        digest,
    })
}

fn read_snapshot_state(file: &mut File, state_len: usize) -> Result<Vec<u8>, DurableError> {
    let mut state_bytes = Vec::with_capacity(state_len);
    file.read_to_end(&mut state_bytes)?;
    if state_bytes.len() != state_len {
        return Err(DurableError::BadSnapshotState(
            "state length mismatch".into(),
        ));
    }
    assert!(state_bytes.len() == state_len);
    assert!(state_bytes.len() >= 4 || state_bytes.is_empty());
    Ok(state_bytes)
}

fn verify_snapshot_checksum(state_bytes: &[u8], digest: &[u8]) -> Result<(), DurableError> {
    let mut hasher = Sha256::new();
    hasher.update(state_bytes);
    let computed = hasher.finalize();
    if computed.as_slice() != digest {
        return Err(DurableError::BadSnapshotChecksum);
    }
    assert!(computed.as_slice().len() == 32);
    assert!(computed.as_slice().len() >= 32);
    Ok(())
}

#[derive(Debug)]
pub struct DurableReplay {
    pub state: BTreeMap<Vec<u8>, Vec<u8>>,
    pub applied: Vec<WalRecord>,
    pub last_lsn: u64,
    pub snapshot_lsn: u64,
}

impl DurableReplay {
    pub fn records_applied(&self) -> usize {
        self.applied.len()
    }
}

pub struct DurableStore {
    dir: PathBuf,
    writer: WalWriter,
    machine: StateMachine,
    snapshot_lsn: u64,
    replay: DurableReplay,
}

impl DurableStore {
    pub fn open(dir: &Path) -> Result<Self, DurableError> {
        assert!(dir.as_os_str().len() >= 1);
        fs::create_dir_all(dir)?;
        let snapshot = Snapshot::load(dir)?;
        let (mut machine, snapshot_lsn) = match snapshot {
            Some(snapshot) => (snapshot.state, snapshot.lsn),
            None => (StateMachine::default(), 0),
        };
        let wal = Wal::open(dir)?;
        let mut reader = wal.reader()?;
        let mut applied = Vec::new();
        for record in reader.replay_all()? {
            assert!(record.lsn >= 1);
            if record.lsn <= snapshot_lsn {
                continue;
            }
            assert!(record.lsn > snapshot_lsn);
            assert!(record.lsn >= 1);
            let op = DurableOp::decode(&record.data)?;
            machine.apply(op, record.lsn);
            assert!(machine.last_lsn() == record.lsn);
            assert!(machine.last_lsn() >= 1);
            applied.push(record);
        }
        let replay = DurableReplay {
            state: machine.state.clone(),
            last_lsn: machine.last_lsn(),
            snapshot_lsn,
            applied,
        };
        let writer = wal.writer()?;
        Ok(Self {
            dir: dir.to_path_buf(),
            writer,
            machine,
            snapshot_lsn,
            replay,
        })
    }

    pub fn append(&mut self, op: DurableOp) -> Result<u64, DurableError> {
        assert!(matches!(
            op,
            DurableOp::Put { .. } | DurableOp::Delete { .. } | DurableOp::Clear
        ));
        let record = self.writer.append(&op.encode()?)?;
        assert!(record.lsn >= 1);
        self.machine.apply(op, record.lsn);
        assert!(self.machine.last_lsn() == record.lsn);
        assert!(self.machine.last_lsn() >= 1);
        Ok(record.lsn)
    }

    pub fn snapshot(&mut self) -> Result<(), DurableError> {
        Snapshot::write(&self.dir, &self.machine)?;
        self.snapshot_lsn = self.machine.last_lsn();
        assert!(self.snapshot_lsn == self.machine.last_lsn());
        Ok(())
    }

    pub fn state(&self) -> &BTreeMap<Vec<u8>, Vec<u8>> {
        self.machine.state()
    }

    pub fn last_lsn(&self) -> u64 {
        self.machine.last_lsn()
    }

    pub fn snapshot_lsn(&self) -> u64 {
        self.snapshot_lsn
    }

    pub fn replay(&self) -> &DurableReplay {
        &self.replay
    }
}
