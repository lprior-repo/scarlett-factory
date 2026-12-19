//! Single-host rehearsal. Ten child processes, one outstanding grant per process.
//! The parent keeps the ledger in memory; this does not measure durable dispatch.
use scarlett_core::contracts::factory_dispatch_cycle::{Cycle, Pool, Slot, Stage};
use scarlett_core::contracts::factory_dispatch_policy::SlotsInUse;
use scarlett_core::{guards, lease::LeasePool};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const WORKERS: usize = 10;
const AGENTS: usize = 100;
const HOLD: u8 = 1;
const ACK: u8 = 2;
// Kind, logical agent, generation, SHA-256 of the work input.
type Frame = [u8; 42];

fn dispatch(agent: u8, epoch: u64, hold: bool) -> Frame {
    let mut frame = [0; 42];
    frame[0] = if hold { HOLD } else { 0 };
    frame[1] = agent;
    frame[2..10].copy_from_slice(&epoch.to_le_bytes());
    frame
}

fn worker() -> io::Result<()> {
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    loop {
        let mut frame = [0; 42];
        if input.read(&mut frame[..1])? == 0 {
            return Ok(());
        }
        input.read_exact(&mut frame[1..])?;
        if frame[0] != HOLD {
            frame[0] = ACK;
            let result = Sha256::digest([frame[1]]);
            frame[10..].copy_from_slice(&result);
        }
        // HOLD is a barrier, not a result. The parent kills this worker while
        // it is waiting for a second message, before it can complete the grant.
        output.write_all(&frame)?;
        output.flush()?;
    }
}

struct Worker {
    child: Child,
    replies: Receiver<Frame>,
    reader: Option<JoinHandle<()>>,
}
impl Worker {
    fn spawn() -> Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg("--worker")
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut stdout = child.stdout.take().ok_or("missing worker output")?;
        let (tx, replies) = mpsc::sync_channel(1);
        let mut process = Self {
            child,
            replies,
            reader: None,
        };
        process.reader = Some(thread::Builder::new().spawn(move || {
            let mut frame = [0; 42];
            while stdout.read_exact(&mut frame).is_ok() {
                if tx.try_send(frame).is_err() {
                    break;
                }
            }
        })?);
        Ok(process)
    }
    fn send(&mut self, frame: Frame) -> Result<()> {
        self.child
            .stdin
            .as_mut()
            .ok_or("missing worker input")?
            .write_all(&frame)?;
        Ok(())
    }
    fn receive(&self, deadline: Instant) -> Result<Frame> {
        Ok(self
            .replies
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))?)
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

fn accept(frame: Frame, agent: u8, epoch: u64, done: &mut [bool; AGENTS]) -> bool {
    let mut generation = [0; 8];
    generation.copy_from_slice(&frame[2..10]);
    if frame[0] != ACK
        || frame[1] != agent
        || !guards::current(epoch, u64::from_le_bytes(generation))
        || frame[10..] != Sha256::digest([agent])[..]
        || done[usize::from(agent)]
    {
        return false;
    }
    done[usize::from(agent)] = true;
    true
}

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    if let Some(mode) = args.next() {
        if mode == "--worker" && args.next().is_none() {
            return Ok(worker()?);
        }
        return Err("unexpected worker trial argument".into());
    }
    let start = Instant::now();
    let deadline = start + Duration::from_secs(10);
    let mut workers = (0..WORKERS)
        .map(|_| Worker::spawn().map(Some))
        .collect::<Result<Vec<_>>>()?;
    let mut leases = [const { LeasePool::<1>::new() }; WORKERS];
    let mut done = [false; AGENTS];
    let mut cycle = Cycle::new(SlotsInUse::default());
    let mut recoveries = 0;
    let mut stale = 0;
    for base in (0..AGENTS).step_by(WORKERS) {
        let request = cycle
            .request(Stage::PendingStarts)
            .ok_or("run capacity not restored")?;
        let slots = cycle.record_batch(request, WORKERS);
        assert_eq!(slots.len(), WORKERS);
        for (i, worker) in workers.iter_mut().enumerate() {
            let agent = u8::try_from(base + i)?;
            let epoch = leases[i].acquire(0).map_err(|_| "lease unavailable")?;
            worker
                .as_mut()
                .ok_or("missing worker")?
                .send(dispatch(agent, epoch, agent == 3))?;
        }
        for (i, slot) in slots.into_iter().enumerate() {
            assert!(matches!(slot, Slot::Run));
            let agent = u8::try_from(base + i)?;
            let lease = &mut leases[i];
            let mut reply = workers[i]
                .as_ref()
                .ok_or("missing worker")?
                .receive(deadline)?;
            if matches!(agent, 3 | 7) {
                // For #7 retain a real reply until its producing epoch is gone.
                if agent == 3 {
                    assert_eq!(reply, dispatch(agent, lease.fence(), true));
                }
                drop(workers[i].take());
                assert!(lease.force_revoke());
                let epoch = lease.acquire(0).map_err(|_| "replacement unavailable")?;
                if agent == 7 {
                    assert_eq!(reply[0], ACK);
                    assert!(!accept(reply, agent, epoch, &mut done));
                    stale += 1;
                }
                let mut replacement = Worker::spawn()?;
                replacement.send(dispatch(agent, epoch, false))?;
                reply = replacement.receive(deadline)?;
                workers[i] = Some(replacement);
                recoveries += 1;
            }
            assert!(accept(reply, agent, lease.fence(), &mut done));
            assert!(!accept(reply, agent, lease.fence(), &mut done));
            lease.release(0).map_err(|_| "lost ownership")?;
            assert!(cycle.settle(Pool::Run));
        }
    }
    drop(workers);
    assert!(done.iter().all(|&v| v));
    assert!(
        leases
            .iter()
            .all(|l| l.owner().is_none() && l.check_invariant())
    );
    assert_eq!((recoveries, stale), (2, 1));
    println!(
        "{}",
        json!({"scope":"local processes, in-memory claims, synthetic hash work", "workers":WORKERS,"logical_agents":AGENTS,"accepted":done.iter().filter(|&&v|v).count(),"recoveries":recoveries,"stale_rejected":stale,"elapsed_us":start.elapsed().as_micros()})
    );
    Ok(())
}
