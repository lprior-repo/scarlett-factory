 
 
 
 
 
 
 
 
 
 
 
 
 
 
 
use scarlett_core::contracts::factory_dispatch_cycle::{Cycle, Pool, Slot, Stage};
use scarlett_core::contracts::factory_dispatch_policy::SlotsInUse;
use scarlett_core::{guards, lease::LeasePool};
use serde_json::{Value, json};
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
 
const GRANT_DEADLINE: Duration = Duration::from_secs(2);
 
const RUN_DEADLINE: Duration = Duration::from_secs(10);
 
type Frame = [u8; 42];
 
type Reply = (Frame, Instant);

 
 
 
#[derive(Clone, Copy, Default)]
struct ProcessEvidence {
    processes: u32,
    accepted: u32,
    rejected: u32,
    last_accepted_us: u64,
    slowest_reply_us: u64,
}

fn micros(from: Instant, to: Instant) -> u64 {
    u64::try_from(to.saturating_duration_since(from).as_micros()).unwrap_or(u64::MAX)
}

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
         
         
        output.write_all(&frame)?;
        output.flush()?;
    }
}

struct Worker {
    child: Child,
    replies: Receiver<Reply>,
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
                if tx.try_send((frame, Instant::now())).is_err() {
                    break;
                }
            }
        })?);
        Ok(process)
    }
    fn send(&mut self, frame: Frame) -> Result<Instant> {
        let sent_at = Instant::now();
        self.child
            .stdin
            .as_mut()
            .ok_or("missing worker input")?
            .write_all(&frame)?;
        Ok(sent_at)
    }
     
     
    fn receive(&self, sent_at: Instant, run_deadline: Instant) -> Result<Reply> {
        let deadline = (sent_at + GRANT_DEADLINE).min(run_deadline);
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
    let run_deadline = start + RUN_DEADLINE;
    let mut workers = (0..WORKERS)
        .map(|_| Worker::spawn().map(Some))
        .collect::<Result<Vec<_>>>()?;
    let mut leases = [const { LeasePool::<1>::new() }; WORKERS];
    let mut done = [false; AGENTS];
    let mut cycle = Cycle::new(SlotsInUse::default());
    let mut recoveries = 0usize;
    let mut stale = 0usize;
    let mut procs = [ProcessEvidence {
        processes: 1,
        ..ProcessEvidence::default()
    }; WORKERS];
    let mut sent = 0usize;
    let mut replies = 0usize;
    let mut barriers = 0usize;
    let mut refusals = 0usize;
    let mut restorations = 0usize;
     
    let mut queued = AGENTS;
    let mut peak_backlog = 0usize;
    let mut waves: Vec<Value> = Vec::with_capacity(AGENTS / WORKERS);
    let mut worker_losses: Vec<Value> = Vec::new();
    for base in (0..AGENTS).step_by(WORKERS) {
        let request = cycle
            .request(Stage::PendingStarts)
            .ok_or("run capacity not restored")?;
        let slots = cycle.record_batch(request, WORKERS);
        assert_eq!(slots.len(), WORKERS);
         
        queued -= slots.len();
        let backlog = queued;
        peak_backlog = peak_backlog.max(backlog);
        assert!(
            cycle.request(Stage::PendingStarts).is_none(),
            "ten held grants must saturate run capacity"
        );
        refusals += 1;
        let mut wave_recoveries = 0usize;
        let mut sent_at = [start; WORKERS];
        for (i, worker) in workers.iter_mut().enumerate() {
            let agent = u8::try_from(base + i)?;
            let epoch = leases[i].acquire(0).map_err(|_| "lease unavailable")?;
            sent_at[i] = worker.as_mut().ok_or("missing worker")?.send(dispatch(
                agent,
                epoch,
                agent == 3,
            ))?;
            sent += 1;
        }
        let mut first_us = u64::MAX;
        let mut last_us = 0u64;
        for (i, slot) in slots.into_iter().enumerate() {
            assert!(matches!(slot, Slot::Run));
            let agent = u8::try_from(base + i)?;
            let lease = &mut leases[i];
            let (mut reply, mut arrived) = workers[i]
                .as_ref()
                .ok_or("missing worker")?
                .receive(sent_at[i], run_deadline)?;
            replies += 1;
            procs[i].slowest_reply_us = procs[i].slowest_reply_us.max(micros(sent_at[i], arrived));
            if matches!(agent, 3 | 7) {
                 
                if agent == 3 {
                    assert_eq!(reply, dispatch(agent, lease.fence(), true));
                    barriers += 1;
                }
                let lost_at = Instant::now();
                drop(workers[i].take());
                assert!(lease.force_revoke());
                let epoch = lease.acquire(0).map_err(|_| "replacement unavailable")?;
                if agent == 7 {
                    assert_eq!(reply[0], ACK);
                    assert!(!accept(reply, agent, epoch, &mut done));
                    stale += 1;
                }
                procs[i].rejected += 1;
                let mut replacement = Worker::spawn()?;
                let resent_at = replacement.send(dispatch(agent, epoch, false))?;
                sent += 1;
                (reply, arrived) = replacement.receive(resent_at, run_deadline)?;
                replies += 1;
                procs[i].slowest_reply_us =
                    procs[i].slowest_reply_us.max(micros(resent_at, arrived));
                procs[i].processes += 1;
                workers[i] = Some(replacement);
                recoveries += 1;
                wave_recoveries += 1;
                worker_losses.push(json!({
                    "agent": agent,
                    "slot": i,
                    "wave": base / WORKERS,
                    "backlog_at_loss": backlog,
                    "recovery_us": micros(lost_at, arrived),
                }));
            }
            assert!(accept(reply, agent, lease.fence(), &mut done));
            assert!(!accept(reply, agent, lease.fence(), &mut done));
            let accepted_us = micros(start, arrived);
            procs[i].accepted += 1;
            procs[i].last_accepted_us = accepted_us;
            first_us = first_us.min(accepted_us);
            last_us = last_us.max(accepted_us);
            lease.release(0).map_err(|_| "lost ownership")?;
            assert!(cycle.settle(Pool::Run));
        }
         
        let restored = cycle
            .request(Stage::PendingStarts)
            .ok_or("run capacity not restored")?;
        assert_eq!(restored.limit, WORKERS);
        restorations += 1;
        waves.push(json!({
            "wave": base / WORKERS,
            "backlog_behind_saturated_slots": backlog,
            "worker_recoveries": wave_recoveries,
            "first_accept_us": first_us,
            "last_accept_us": last_us,
            "accept_spread_us": last_us - first_us,
            "settled_at_us": micros(start, Instant::now()),
            "run_slots_free_after_settle": restored.limit,
        }));
    }
    drop(workers);
    assert!(done.iter().all(|&v| v));
    assert!(
        leases
            .iter()
            .all(|l| l.owner().is_none() && l.check_invariant())
    );
    assert_eq!((recoveries, stale), (2, 1));

     
     
    let accepted = done.iter().filter(|&&v| v).count();
    assert_eq!(accepted, AGENTS);
    assert_eq!(sent, replies, "an input was dropped without a reply");
    assert_eq!(
        sent,
        accepted + stale + barriers,
        "every reply must be accepted, stale or a barrier echo"
    );
    assert_eq!(queued, 0, "the backlog must drain to zero");
    let elapsed = start.elapsed();
    assert!(elapsed < RUN_DEADLINE, "the run exceeded its deadline");
    let slowest = procs.iter().map(|p| p.slowest_reply_us).max().unwrap_or(0);
    assert!(
        u128::from(slowest) < GRANT_DEADLINE.as_micros(),
        "a reply arrived after its per-grant deadline"
    );
    let latest = procs.iter().map(|p| p.last_accepted_us).max().unwrap_or(0);
    let earliest = procs.iter().map(|p| p.last_accepted_us).min().unwrap_or(0);
    let per_process: Vec<Value> = procs
        .iter()
        .enumerate()
        .map(|(slot, p)| {
            json!({
                "slot": slot,
                "processes_started": p.processes,
                "accepted": p.accepted,
                "rejected": p.rejected,
                "last_accepted_us": p.last_accepted_us,
                "slowest_reply_us": p.slowest_reply_us,
            })
        })
        .collect();
    println!(
        "{}",
        json!({
            "scope": "local processes, in-memory claims, synthetic hash work",
            "host_scope": "single host: local child processes of one parent, no network",
            "workers": WORKERS,
            "logical_agents": AGENTS,
            "accepted": accepted,
            "recoveries": recoveries,
            "stale_rejected": stale,
            "elapsed_us": elapsed.as_micros(),
            "matrix": {
                "processes": WORKERS,
                "waves": waves.len(),
                "grants_per_wave": WORKERS,
            },
            "saturation": {
                "peak_backlog": peak_backlog,
                "final_backlog": queued,
                "refused_while_saturated": refusals,
                "restored_after_settle": restorations,
            },
            "waves": waves,
            "worker_losses": worker_losses,
            "per_process": per_process,
            "completion_skew_us": latest - earliest,
            "deadlines": {
                "run_ms": RUN_DEADLINE.as_millis(),
                "per_grant_ms": GRANT_DEADLINE.as_millis(),
                "slowest_reply_us": slowest,
            },
            "inputs": {
                "sent": sent,
                "replies": replies,
                "dropped": sent - replies,
                "accepted": accepted,
                "stale_rejected": stale,
                "barrier_echoes": barriers,
            },
            "measurement": "wall-clock on this host; reply arrival is the parent reader thread's timestamp of a complete frame, not a child-internal completion time; completion skew is the spread of each process slot's last accepted reply",
        })
    );
    Ok(())
}
