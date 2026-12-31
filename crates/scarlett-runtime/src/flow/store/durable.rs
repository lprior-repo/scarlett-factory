//! Durable flow store: `scarlett-durable` WAL + snapshot + state machine.
//!
//! A `DurableStore` appends records to a `scarlett_durable::wal::Wal`,
//! applies each record to an in-memory `StateMachine`, and periodically
//! writes a CRC/sha256-protected snapshot of the machine state. On open it
//! restores the latest snapshot and replays the WAL records after the
//! snapshot's LSN, so the recovered state is identical to the live state.
//!
//! Durability contract: `append` fsyncs the record before returning, so a
//! crash after `append` returns loses nothing; a crash mid-append leaves a
//! torn tail that the WAL truncates on recovery. `snapshot` fsyncs the
//! snapshot file before returning, so a crash after `snapshot` returns keeps
//! the snapshot usable and the WAL replay covers only the records after it.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use scarlett_durable::wal::{Wal, WalError, WalReader, WalRecord, WalWriter};
use sha2::{Digest, Sha256};

/// Snapshot file name inside the store directory.
const SNAPSHOT_FILE: &str = "snapshot.snap";
/// Temporary snapshot file used for atomic rename.
const SNAPSHOT_TMP: &str = "snapshot.snap.tmp";

/// Snapshot header magic, followed by a version word and the snapshot LSN.
const SNAPSHOT_MAGIC: &[u8; 9] = b"SCARSNAP1";
const SNAPSHOT_VERSION: u32 = 1;
/// magic + version + snapshot_lsn + state_len + sha256.
const SNAPSHOT_HEADER_LEN: usize = 9 + 4 + 8 + 8 + 32;

/// Record op kinds stored in the WAL payload.
const OP_PUT: u8 = 1;
const OP_DELETE: u8 = 2;
const OP_CLEAR: u8 = 3;

/// Errors reported by the durable store.
#[derive(Debug, thiserror::Error)]
pub enum DurableError {
    /// Underlying file system error.
    #[error("io error: {0}")]
    Io(#[from] io::Error),
    /// WAL error while appending or replaying.
    #[error("wal error: {0}")]
    Wal(#[from] WalError),
    /// Snapshot file is missing a valid header.
    #[error("bad snapshot header: {0}")]
    BadSnapshotHeader(String),
    /// Snapshot state failed its sha256 checksum.
    #[error("snapshot checksum mismatch")]
    BadSnapshotChecksum,
    /// Snapshot state payload is malformed.
    #[error("bad snapshot state: {0}")]
    BadSnapshotState(String),
    /// WAL record payload is malformed.
    #[error("bad record: {0}")]
    BadRecord(String),
    /// Record op kind is unknown.
    #[error("unknown op kind {0}")]
    UnknownOp(u8),
}

/// A durable store record: one state-machine operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DurableOp {
    /// Insert or replace `key` with `value`.
    Put { key: Vec<u8>, value: Vec<u8> },
    /// Remove `key` if present.
    Delete { key: Vec<u8> },
    /// Remove every key.
    Clear,
}

impl DurableOp {
    /// Encode the op as a WAL payload: op kind, then length-prefixed fields.
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Self::Put { key, value } => {
                out.push(OP_PUT);
                out.extend_from_slice(&(key.len() as u32).to_le_bytes());
                out.extend_from_slice(key);
                out.extend_from_slice(&(value.len() as u32).to_le_bytes());
                out.extend_from_slice(value);
            }
            Self::Delete { key } => {
                out.push(OP_DELETE);
                out.extend_from_slice(&(key.len() as u32).to_le_bytes());
                out.extend_from_slice(key);
            }
            Self::Clear => out.push(OP_CLEAR),
        }
        out
    }

    /// Decode a WAL payload back into an op.
    fn decode(data: &[u8]) -> Result<Self, DurableError> {
        let bad = |what: &str| DurableError::BadRecord(what.to_owned());
        if data.is_empty() {
            return Err(bad("empty payload"));
        }
        let kind = data[0];
        let mut pos = 1;
        let take_len = |data: &[u8], pos: &mut usize| -> Result<usize, DurableError> {
            if *pos + 4 > data.len() {
                return Err(bad("short length prefix"));
            }
            let len = u32::from_le_bytes(data[*pos..*pos + 4].try_into().unwrap()) as usize;
            *pos += 4;
            Ok(len)
        };
        let take = |data: &[u8], pos: &mut usize| -> Result<&[u8], DurableError> {
            let len = take_len(data, pos)?;
            if *pos + len > data.len() {
                return Err(bad("short field"));
            }
            let field = &data[*pos..*pos + len];
            *pos += len;
            Ok(field)
        };
        match kind {
            OP_PUT => {
                let key = take(data, &mut pos)?.to_vec();
                let value = take(data, &mut pos)?.to_vec();
                Ok(Self::Put { key, value })
            }
            OP_DELETE => Ok(Self::Delete { key: take(data, &mut pos)?.to_vec() }),
            OP_CLEAR => Ok(Self::Clear),
            other => Err(DurableError::UnknownOp(other)),
        }
    }
}

/// The durable state machine: a key/value store driven by `DurableOp`s.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StateMachine {
    state: BTreeMap<Vec<u8>, Vec<u8>>,
    /// LSN of the last record applied, or 0 when nothing was applied.
    last_lsn: u64,
}

impl StateMachine {
    /// Apply one op to the machine state.
    pub fn apply(&mut self, op: &DurableOp, lsn: u64) {
        match op {
            DurableOp::Put { key, value } => {
                self.state.insert(key.clone(), value.clone());
            }
            DurableOp::Delete { key } => {
                self.state.remove(key);
            }
            DurableOp::Clear => self.state.clear(),
        }
        self.last_lsn = lsn;
    }

    /// The current machine state.
    pub fn state(&self) -> &BTreeMap<Vec<u8>, Vec<u8>> {
        &self.state
    }

    /// LSN of the last record applied, or 0 when nothing was applied.
    pub fn last_lsn(&self) -> u64 {
        self.last_lsn
    }

    /// Serialize the machine state for a snapshot. Layout: u32 entry count,
    /// then per entry u32 key_len, key bytes, u32 value_len, value bytes.
    fn encode_state(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(self.state.len() as u32).to_le_bytes());
        for (key, value) in &self.state {
            out.extend_from_slice(&(key.len() as u32).to_le_bytes());
            out.extend_from_slice(key);
            out.extend_from_slice(&(value.len() as u32).to_le_bytes());
            out.extend_from_slice(value);
        }
        out
    }

    fn decode_state(bytes: &[u8]) -> Result<Self, DurableError> {
        let bad = |what: &str| DurableError::BadSnapshotState(what.to_owned());
        if bytes.len() < 4 {
            return Err(bad("short state"));
        }
        let count = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let mut pos = 4;
        let mut state = BTreeMap::new();
        for _ in 0..count {
            let key_len = if pos + 4 <= bytes.len() {
                let len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
                pos += 4;
                len
            } else {
                return Err(bad("short key length"));
            };
            if pos + key_len > bytes.len() {
                return Err(bad("short key"));
            }
            let key = bytes[pos..pos + key_len].to_vec();
            pos += key_len;
            let value_len = if pos + 4 <= bytes.len() {
                let len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
                pos += 4;
                len
            } else {
                return Err(bad("short value length"));
            };
            if pos + value_len > bytes.len() {
                return Err(bad("short value"));
            }
            let value = bytes[pos..pos + value_len].to_vec();
            pos += value_len;
            state.insert(key, value);
        }
        Ok(Self { state, last_lsn: 0 })
    }
}

/// A snapshot of the machine state at a given LSN.
#[derive(Debug)]
struct Snapshot {
    /// LSN up to which the snapshot covers (inclusive).
    lsn: u64,
    state: StateMachine,
}

impl Snapshot {
    fn write(dir: &Path, machine: &StateMachine) -> Result<(), DurableError> {
        let state_bytes = machine.encode_state();
        let mut hasher = Sha256::new();
        hasher.update(&state_bytes);
        let digest = hasher.finalize();

        let mut file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(dir.join(SNAPSHOT_TMP))?;
        file.write_all(SNAPSHOT_MAGIC)?;
        file.write_all(&SNAPSHOT_VERSION.to_le_bytes())?;
        file.write_all(&machine.last_lsn().to_le_bytes())?;
        file.write_all(&(state_bytes.len() as u64).to_le_bytes())?;
        file.write_all(&digest)?;
        file.write_all(&state_bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(dir.join(SNAPSHOT_TMP), dir.join(SNAPSHOT_FILE))?;
        let dir_file = File::open(dir)?;
        dir_file.sync_all()?;
        Ok(())
    }

    fn load(dir: &Path) -> Result<Option<Snapshot>, DurableError> {
        let path = dir.join(SNAPSHOT_FILE);
        if !path.exists() {
            return Ok(None);
        }
        let mut file = File::open(&path)?;
        let mut header = [0u8; SNAPSHOT_HEADER_LEN];
        file.read_exact(&mut header).map_err(|e| {
            if e.kind() == io::ErrorKind::UnexpectedEof {
                DurableError::BadSnapshotHeader("short header".into())
            } else {
                DurableError::Io(e)
            }
        })?;
        if header[..9] != *SNAPSHOT_MAGIC {
            return Err(DurableError::BadSnapshotHeader("bad magic".into()));
        }
        let version = u32::from_le_bytes(header[9..13].try_into().unwrap());
        if version != SNAPSHOT_VERSION {
            return Err(DurableError::BadSnapshotHeader(format!(
                "unsupported version {version}"
            )));
        }
        let lsn = u64::from_le_bytes(header[13..21].try_into().unwrap());
        let state_len = u64::from_le_bytes(header[21..29].try_into().unwrap()) as usize;
        let digest = &header[29..61];
        let mut state_bytes = Vec::with_capacity(state_len);
        file.read_to_end(&mut state_bytes)?;
        if state_bytes.len() != state_len {
            return Err(DurableError::BadSnapshotState("state length mismatch".into()));
        }
        let mut hasher = Sha256::new();
        hasher.update(&state_bytes);
        if hasher.finalize() != digest {
            return Err(DurableError::BadSnapshotChecksum);
        }
        let mut state = StateMachine::decode_state(&state_bytes)?;
        state.last_lsn = lsn;
        Ok(Some(Snapshot { lsn, state }))
    }
}

/// Result of replaying a durable store from disk on open.
#[derive(Debug)]
pub struct DurableReplay {
    /// Machine state after snapshot restore + WAL replay.
    pub state: BTreeMap<Vec<u8>, Vec<u8>>,
    /// Records replayed from the WAL (after the snapshot's LSN).
    pub applied: Vec<WalRecord>,
    /// LSN of the last record applied, or 0 when nothing was applied.
    pub last_lsn: u64,
    /// LSN up to which the snapshot covered, or 0 when no snapshot existed.
    pub snapshot_lsn: u64,
}

impl DurableReplay {
    /// Number of WAL records replayed.
    pub fn records_applied(&self) -> usize {
        self.applied.len()
    }
}

/// A durable flow store backed by the `scarlett-durable` WAL.
pub struct DurableStore {
    dir: PathBuf,
    writer: WalWriter,
    machine: StateMachine,
    snapshot_lsn: u64,
    /// Replay performed during `open`.
    replay: DurableReplay,
}

impl DurableStore {
    /// Create or recover a durable store in `dir`.
    pub fn open(dir: &Path) -> Result<Self, DurableError> {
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
            if record.lsn <= snapshot_lsn {
                continue;
            }
            let op = DurableOp::decode(&record.data)?;
            machine.apply(&op, record.lsn);
            applied.push(record);
        }
        let replay = DurableReplay {
            state: machine.state.clone(),
            last_lsn: machine.last_lsn(),
            snapshot_lsn,
            applied,
        };
        let writer = wal.writer()?;
        Ok(Self { dir: dir.to_path_buf(), writer, machine, snapshot_lsn, replay })
    }

    /// Append one op, fsync, and apply it. Returns the assigned LSN.
    pub fn append(&mut self, op: &DurableOp) -> Result<u64, DurableError> {
        let record = self.writer.append(&op.encode())?;
        self.machine.apply(op, record.lsn);
        Ok(record.lsn)
    }

    /// Write a snapshot of the current machine state, fsyncing before
    /// returning. Records appended after the snapshot are replayed on open.
    pub fn snapshot(&mut self) -> Result<(), DurableError> {
        Snapshot::write(&self.dir, &self.machine)?;
        self.snapshot_lsn = self.machine.last_lsn();
        Ok(())
    }

    /// The current machine state.
    pub fn state(&self) -> &BTreeMap<Vec<u8>, Vec<u8>> {
        self.machine.state()
    }

    /// LSN of the last record applied, or 0 when nothing was applied.
    pub fn last_lsn(&self) -> u64 {
        self.machine.last_lsn()
    }

    /// LSN up to which the snapshot covers, or 0 when no snapshot was taken.
    pub fn snapshot_lsn(&self) -> u64 {
        self.snapshot_lsn
    }

    /// The replay performed when the store was opened.
    pub fn replay(&self) -> &DurableReplay {
        &self.replay
    }
}
