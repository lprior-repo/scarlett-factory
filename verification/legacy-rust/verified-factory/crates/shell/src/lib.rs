#![forbid(unsafe_code)]

use engine::domain::{
    ControlCmd, ControlError, ControlPlaneEngine, ControlReply, VerifiedStateMachine,
};
use std::cell::{Cell, RefCell};
use std::io;
use std::rc::Rc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[cfg(not(feature = "sim"))]
pub use tokio::net::{TcpListener, TcpStream};
#[cfg(feature = "sim")]
pub use turmoil::net::{TcpListener, TcpStream};

pub const FRAME_MAGIC: [u8; 2] = *b"VF";

/// Fixed 24-byte checksummed request frame (zero allocations, zero serde overhead):
/// [0..2]:   magic ("VF")
/// [2]:      opcode (0=Submit, 1=Start, 2=Complete, 3=Revoke)
/// [3]:      reserved (must be 0)
/// [4..6]:   tenant_id (u16 LE)
/// [6..8]:   slot (u16 LE)
/// [8..16]:  arg64 (idem_key or fence, u64 LE)
/// [16..20]: reserved (must be 0)
/// [20..24]: FNV-1a 32-bit checksum over bytes [0..20] (u32 LE)
pub const REQ_FRAME_LEN: usize = 24;

/// Fixed 20-byte checksummed response frame:
/// [0..2]:   magic ("VF")
/// [2]:      status (0=Ok, 1..6=ControlError, 255=BadFrame)
/// [3]:      deduplicated (0 or 1)
/// [4..6]:   slot (u16 LE)
/// [6..14]:  fence (u64 LE)
/// [14..16]: reserved (must be 0)
/// [16..20]: FNV-1a 32-bit checksum over bytes [0..16] (u32 LE)
pub const RESP_FRAME_LEN: usize = 20;

#[inline]
pub const fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u32;
        hash = hash.wrapping_mul(0x0100_0193);
        i += 1;
    }
    hash
}

pub fn encode_request(cmd: ControlCmd) -> [u8; REQ_FRAME_LEN] {
    let mut buf = [0u8; REQ_FRAME_LEN];
    buf[0..2].copy_from_slice(&FRAME_MAGIC);
    match cmd {
        ControlCmd::Submit {
            tenant_id,
            idem_key,
        } => {
            buf[2] = 0;
            buf[4..6].copy_from_slice(&tenant_id.to_le_bytes());
            buf[8..16].copy_from_slice(&idem_key.to_le_bytes());
        }
        ControlCmd::Start { tenant_id, slot } => {
            buf[2] = 1;
            buf[4..6].copy_from_slice(&tenant_id.to_le_bytes());
            buf[6..8].copy_from_slice(&slot.to_le_bytes());
        }
        ControlCmd::Complete {
            tenant_id,
            slot,
            fence,
        } => {
            buf[2] = 2;
            buf[4..6].copy_from_slice(&tenant_id.to_le_bytes());
            buf[6..8].copy_from_slice(&slot.to_le_bytes());
            buf[8..16].copy_from_slice(&fence.to_le_bytes());
        }
        ControlCmd::Revoke { tenant_id, slot } => {
            buf[2] = 3;
            buf[4..6].copy_from_slice(&tenant_id.to_le_bytes());
            buf[6..8].copy_from_slice(&slot.to_le_bytes());
        }
    }
    let csum = fnv1a_32(&buf[0..20]);
    buf[20..24].copy_from_slice(&csum.to_le_bytes());
    buf
}

pub fn decode_request(buf: &[u8; REQ_FRAME_LEN]) -> Option<ControlCmd> {
    if buf[0..2] != FRAME_MAGIC {
        return None;
    }
    if buf[3] != 0 || buf[16..20] != [0, 0, 0, 0] {
        return None;
    }
    let expected = u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]);
    if fnv1a_32(&buf[0..20]) != expected {
        return None;
    }

    let tenant_id = u16::from_le_bytes([buf[4], buf[5]]);
    let slot = u16::from_le_bytes([buf[6], buf[7]]);
    let arg64 = u64::from_le_bytes([
        buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
    ]);

    match buf[2] {
        0 => Some(ControlCmd::Submit {
            tenant_id,
            idem_key: arg64,
        }),
        1 => Some(ControlCmd::Start { tenant_id, slot }),
        2 => Some(ControlCmd::Complete {
            tenant_id,
            slot,
            fence: arg64,
        }),
        3 => Some(ControlCmd::Revoke { tenant_id, slot }),
        _ => None,
    }
}

pub fn encode_response(res: Result<ControlReply, ControlError>) -> [u8; RESP_FRAME_LEN] {
    let mut buf = [0u8; RESP_FRAME_LEN];
    buf[0..2].copy_from_slice(&FRAME_MAGIC);
    match res {
        Ok(r) => {
            buf[2] = 0;
            buf[3] = u8::from(r.deduplicated);
            buf[4..6].copy_from_slice(&r.slot.to_le_bytes());
            buf[6..14].copy_from_slice(&r.fence.to_le_bytes());
        }
        Err(e) => {
            buf[2] = match e {
                ControlError::CapacityFull => 1,
                ControlError::InvalidSlot => 2,
                ControlError::TenantMismatch => 3,
                ControlError::InvalidTransition => 4,
                ControlError::StaleFence => 5,
                ControlError::FenceExhausted => 6,
            };
        }
    }
    let csum = fnv1a_32(&buf[0..16]);
    buf[16..20].copy_from_slice(&csum.to_le_bytes());
    buf
}

pub fn encode_bad_frame_response() -> [u8; RESP_FRAME_LEN] {
    let mut buf = [0u8; RESP_FRAME_LEN];
    buf[0..2].copy_from_slice(&FRAME_MAGIC);
    buf[2] = 255;
    let csum = fnv1a_32(&buf[0..16]);
    buf[16..20].copy_from_slice(&csum.to_le_bytes());
    buf
}

pub fn decode_response(buf: &[u8; RESP_FRAME_LEN]) -> Option<Result<ControlReply, ControlError>> {
    if buf[0..2] != FRAME_MAGIC || buf[14..16] != [0, 0] {
        return None;
    }
    let expected = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);
    if fnv1a_32(&buf[0..16]) != expected {
        return None;
    }
    match buf[2] {
        0 => Some(Ok(ControlReply {
            deduplicated: buf[3] != 0,
            slot: u16::from_le_bytes([buf[4], buf[5]]),
            fence: u64::from_le_bytes([
                buf[6], buf[7], buf[8], buf[9], buf[10], buf[11], buf[12], buf[13],
            ]),
        })),
        1 => Some(Err(ControlError::CapacityFull)),
        2 => Some(Err(ControlError::InvalidSlot)),
        3 => Some(Err(ControlError::TenantMismatch)),
        4 => Some(Err(ControlError::InvalidTransition)),
        5 => Some(Err(ControlError::StaleFence)),
        6 => Some(Err(ControlError::FenceExhausted)),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ShardConfig {
    pub max_concurrent_conns: usize,
    pub io_timeout: Duration,
}

impl Default for ShardConfig {
    fn default() -> Self {
        Self {
            max_concurrent_conns: 1024,
            io_timeout: Duration::from_secs(5),
        }
    }
}

/// Lock-free RAII connection guard for single-threaded shards (no atomic traffic).
struct ConnGuard {
    active: Rc<Cell<usize>>,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.active.set(self.active.get().saturating_sub(1));
    }
}

/// Thread-per-core shard server: owns `ControlPlaneEngine` locally with zero locks,
/// bounded concurrent connections, and per-frame Slowloris I/O timeouts.
pub async fn run_shard_server<const SLOTS: usize>(
    bind_addr: &str,
    engine: Rc<RefCell<ControlPlaneEngine<SLOTS>>>,
    cfg: ShardConfig,
) -> io::Result<()> {
    let listener = TcpListener::bind(bind_addr).await?;
    let active_conns = Rc::new(Cell::new(0usize));

    loop {
        let (mut stream, _) = listener.accept().await?;
        if active_conns.get() >= cfg.max_concurrent_conns {
            drop(stream);
            continue;
        }
        active_conns.set(active_conns.get() + 1);
        let guard = ConnGuard {
            active: Rc::clone(&active_conns),
        };
        let shard = Rc::clone(&engine);
        let io_timeout = cfg.io_timeout;

        tokio::task::spawn_local(async move {
            let _conn_guard = guard;
            let mut req_buf = [0u8; REQ_FRAME_LEN];
            loop {
                match tokio::time::timeout(io_timeout, stream.read_exact(&mut req_buf)).await {
                    Ok(Ok(_)) => {}
                    _ => break, // EOF, read error, or Slowloris timeout
                }

                let resp_buf = match decode_request(&req_buf) {
                    Some(cmd) => {
                        let mut eng = shard.borrow_mut();
                        let res = eng.apply(cmd);
                        debug_assert!(eng.check_invariant(), "Verified core invariant violated!");
                        encode_response(res)
                    }
                    None => encode_bad_frame_response(),
                };

                match tokio::time::timeout(io_timeout, stream.write_all(&resp_buf)).await {
                    Ok(Ok(())) => {}
                    _ => break,
                }
            }
        });
    }
}
