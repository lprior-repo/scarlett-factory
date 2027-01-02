use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::thread;
use std::time::{Duration, Instant};

use bytes::BytesMut;
use pty_process::{Command, OwnedReadPty, OwnedWritePty, Size};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Child;
use tokio::task::{self, JoinHandle};

use super::local_command::{build_env, resolve_cwd};
use super::local_sandbox::LocalSandboxSpec;

pub const READ_CHUNK_BYTES: usize = 16 * 1024;

const SHELL: &str = "/bin/sh";
const DEFAULT_TERM: &str = "xterm-256color";
const DEFAULT_LANG: &str = "C.UTF-8";
const KILL_BUDGET: Duration = Duration::from_secs(2);
const KILL_POLL: Duration = Duration::from_millis(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PtySize {
    pub cols: u16,
    pub rows: u16,
}

impl Default for PtySize {
    fn default() -> Self {
        Self {
            cols: 120,
            rows: 32,
        }
    }
}

impl From<PtySize> for Size {
    fn from(size: PtySize) -> Self {
        Self::new(size.rows, size.cols)
    }
}

#[derive(Debug)]
pub struct LocalPty {
    pub input: PtyInput,
    pub output: PtyOutput,
    pub shell: PtyShell,
}

pub fn open(
    host_path: Option<&str>,
    spec: &LocalSandboxSpec,
    size: PtySize,
) -> io::Result<LocalPty> {
    let (pty, terminal) = pty_process::open().map_err(io::Error::other)?;
    pty.resize(size.into()).map_err(io::Error::other)?;
    let child = Command::new(SHELL)
        .current_dir(resolve_cwd(&spec.working_directory, None))
        .env_clear()
        .envs(terminal_env(host_path, &spec.env))
        .spawn(terminal)
        .map_err(io::Error::other)?;
    let shell = PtyShell::new(child)?;
    let (output, input) = pty.into_split();
    Ok(LocalPty {
        input: PtyInput(input),
        output: PtyOutput(output),
        shell,
    })
}

fn terminal_env(
    host_path: Option<&str>,
    sandbox_env: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut env = build_env(host_path, sandbox_env, None);
    for (key, value) in [("TERM", DEFAULT_TERM), ("LANG", DEFAULT_LANG)] {
        env.entry(key.to_owned())
            .or_insert_with(|| value.to_owned());
    }
    env
}

#[derive(Debug)]
pub struct PtyInput(OwnedWritePty);

impl PtyInput {
    pub async fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes).await.map_err(|error| {
            if terminal_closed(&error) {
                io::ErrorKind::BrokenPipe.into()
            } else {
                error
            }
        })
    }

    pub fn resize(&self, size: PtySize) -> io::Result<()> {
        self.0.resize(size.into()).map_err(io::Error::other)
    }
}

#[derive(Debug)]
pub struct PtyOutput(OwnedReadPty);

impl PtyOutput {
    pub async fn read(&mut self, buffer: &mut BytesMut) -> io::Result<usize> {
        buffer.reserve(READ_CHUNK_BYTES);
        match self.0.read_buf(buffer).await {
            Err(error) if terminal_closed(&error) => Ok(0),
            result => result,
        }
    }
}

fn terminal_closed(error: &io::Error) -> bool {
    error.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error())
}

#[derive(Debug)]
pub struct PtyShell {
    child: Child,
    leader: Pid,
    exit: Option<JoinHandle<io::Result<()>>>,
}

impl PtyShell {
    fn new(child: Child) -> io::Result<Self> {
        let leader = child
            .id()
            .and_then(|id| i32::try_from(id).ok())
            .and_then(Pid::from_raw)
            .ok_or_else(|| io::Error::other("terminal shell has no process id"))?;
        Ok(Self {
            child,
            leader,
            exit: Some(task::spawn_blocking(move || wait_without_reaping(leader))),
        })
    }

    pub fn pid(&self) -> u32 {
        self.leader.as_raw_nonzero().get().unsigned_abs()
    }

    pub async fn exited(&mut self) -> io::Result<()> {
        let Some(exit) = &mut self.exit else {
            return Ok(());
        };
        let result = exit.await.map_err(io::Error::other)?;
        self.exit = None;
        result
    }

    pub async fn end(self) -> io::Result<()> {
        task::spawn_blocking(move || drop(self))
            .await
            .map_err(io::Error::other)
    }
}

impl Drop for PtyShell {
    fn drop(&mut self) {
        end_session(&mut self.child, self.leader);
    }
}

fn wait_without_reaping(leader: Pid) -> io::Result<()> {
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOWAIT;
    loop {
        match waitid(WaitId::Pid(leader), options) {
            Ok(_) => return Ok(()),
            Err(rustix::io::Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}

fn end_session(child: &mut Child, leader: Pid) {
    let deadline = Instant::now() + KILL_BUDGET;
    let mut sessions = BTreeSet::from([leader.as_raw_nonzero().get()]);
    loop {
        let groups = match live_groups(&mut sessions) {
            Ok(groups) => groups,
            Err(error) => {
                tracing::warn!(%error, "could not list terminal processes");
                BTreeSet::from([leader.as_raw_nonzero().get()])
            }
        };
        for group in groups.iter().copied().filter_map(Pid::from_raw) {
            let _ = kill_process_group(group, Signal::KILL);
        }
        let reaped = groups.is_empty() && !matches!(child.try_wait(), Ok(None));
        if reaped {
            return;
        }
        if Instant::now() >= deadline {
            tracing::warn!(shell = %leader.as_raw_nonzero(), "terminal processes outlived the kill signal");
            return;
        }
        thread::sleep(KILL_POLL);
    }
}

fn live_groups(sessions: &mut BTreeSet<i32>) -> io::Result<BTreeSet<i32>> {
    let mut processes = Vec::new();
    for entry in fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
        else {
            continue;
        };
        if let Ok(stat) = fs::read_to_string(entry.path().join("stat"))
            && let Some(process) = Process::parse(pid, &stat)
        {
            processes.push(process);
        }
    }
    let mut members = BTreeSet::new();
    loop {
        let before = members.len();
        for process in &processes {
            if sessions.contains(&process.session) || members.contains(&process.parent) {
                members.insert(process.pid);
                sessions.insert(process.session);
            }
        }
        if members.len() == before {
            break;
        }
    }
    Ok(processes
        .iter()
        .filter(|process| process.running && members.contains(&process.pid))
        .map(|process| process.group)
        .collect())
}

#[derive(Debug, PartialEq, Eq)]
struct Process {
    pid: i32,
    parent: i32,
    group: i32,
    session: i32,
    running: bool,
}

impl Process {
    fn parse(pid: i32, stat: &str) -> Option<Self> {
        let (_, fields) = stat.rsplit_once(") ")?;
        let mut fields = fields.split(' ');
        let state = fields.next()?;
        let mut number = || fields.next()?.parse::<i32>().ok();
        Some(Self {
            pid,
            parent: number()?,
            group: number()?,
            session: number()?,
            running: !matches!(state, "Z" | "X"),
        })
    }
}

#[cfg(test)]
#[path = "local_pty_tests.rs"]
mod tests;
