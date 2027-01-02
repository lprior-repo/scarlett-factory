use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::time::Duration;

use bytes::BytesMut;
use tokio::time::timeout;

use super::{LocalPty, LocalSandboxSpec, Process, PtyOutput, PtySize, open};

const WAIT: Duration = Duration::from_secs(10);

fn spec(directory: &Path) -> LocalSandboxSpec {
    LocalSandboxSpec {
        id: "terminal".to_owned(),
        working_directory: directory.to_string_lossy().into_owned(),
        timeout_ms: 1_000,
        env: BTreeMap::from([
            ("SANDBOX".to_owned(), "yes".to_owned()),
            ("PS1".to_owned(), "$ ".to_owned()),
        ]),
    }
}

fn open_in(directory: &Path) -> io::Result<LocalPty> {
    open(
        Some("/usr/bin:/bin"),
        &spec(directory),
        PtySize { cols: 90, rows: 25 },
    )
}

async fn type_line(pty: &mut LocalPty, line: &str) -> io::Result<()> {
    let mut rest = line.as_bytes();
    while !rest.is_empty() {
        let written = pty.input.write(rest).await?;
        rest = &rest[written..];
    }
    Ok(())
}

async fn read_until(output: &mut PtyOutput, wanted: &str) -> io::Result<String> {
    let mut seen = BytesMut::new();
    timeout(WAIT, async {
        loop {
            let text = String::from_utf8_lossy(&seen).into_owned();
            if text.contains(wanted) {
                return Ok(text);
            }
            if output.read(&mut seen).await? == 0 {
                return Err(io::Error::other(format!(
                    "ended before {wanted:?}: {text:?}"
                )));
            }
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, wanted.to_owned()))?
}

fn running(pid: i32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| Process::parse(pid, &stat))
        .is_some_and(|process| process.running)
}

async fn written_pid(path: &Path) -> io::Result<i32> {
    timeout(WAIT, async {
        loop {
            if let Ok(text) = std::fs::read_to_string(path)
                && text.ends_with('\n')
                && let Ok(pid) = text.trim().parse()
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, path.display().to_string()))
}

#[tokio::test]
async fn the_shell_gets_the_spec_directory_environment_and_first_size() -> io::Result<()> {
    let directory = tempfile::tempdir()?;
    let directory = directory.path().canonicalize()?;
    let mut pty = open_in(&directory)?;
    type_line(
        &mut pty,
        "printf '<%s|%s|%s|%s|%s>\\n' \"$PWD\" \"$SANDBOX\" \"$PATH\" \"$TERM\" \"$CARGO_HOME\"; stty size\n",
    )
    .await?;
    let expected = format!(
        "<{}|yes|/usr/bin:/bin|xterm-256color|>",
        directory.display()
    );
    read_until(&mut pty.output, &expected).await?;
    read_until(&mut pty.output, "25 90").await?;
    Ok(())
}

#[tokio::test]
async fn the_shell_leads_its_own_session() -> io::Result<()> {
    let directory = tempfile::tempdir()?;
    let pty = open_in(directory.path())?;
    let pid = i32::try_from(pty.shell.pid()).map_err(io::Error::other)?;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let process = Process::parse(pid, &stat).ok_or_else(|| io::Error::other("stat"))?;
    assert_eq!((process.group, process.session), (pid, pid));
    Ok(())
}

#[tokio::test]
async fn ending_kills_background_jobs_that_ignore_hangup_and_detached_children() -> io::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut pty = open_in(directory.path())?;
    let shell = i32::try_from(pty.shell.pid()).map_err(io::Error::other)?;
    type_line(
        &mut pty,
        "(trap '' HUP TERM; exec sleep 300) & echo $! > job\n\
         sh -c 'setsid sleep 301 & echo $! > detached; wait' &\n",
    )
    .await?;
    let job = written_pid(&directory.path().join("job")).await?;
    let detached = written_pid(&directory.path().join("detached")).await?;
    assert!(running(shell) && running(job) && running(detached));
    pty.shell.end().await?;
    assert!(!Path::new(&format!("/proc/{shell}")).exists());
    assert!(!running(job));
    assert!(!running(detached));
    Ok(())
}

#[tokio::test]
async fn exit_is_reported_while_a_background_job_holds_the_terminal() -> io::Result<()> {
    let directory = tempfile::tempdir()?;
    let mut pty = open_in(directory.path())?;
    type_line(
        &mut pty,
        "(trap '' HUP; exec sleep 300) & echo $! > job; echo last-words; exit\n",
    )
    .await?;
    let job = written_pid(&directory.path().join("job")).await?;
    timeout(WAIT, pty.shell.exited())
        .await
        .map_err(io::Error::other)??;
    assert!(running(job));
    pty.shell.end().await?;
    assert!(!running(job));
    read_until(&mut pty.output, "last-words\r\n").await?;
    let mut rest = BytesMut::new();
    while timeout(WAIT, pty.output.read(&mut rest))
        .await
        .map_err(io::Error::other)??
        > 0
    {}
    Ok(())
}

#[tokio::test]
async fn a_missing_directory_is_an_error() {
    let missing = Path::new("/nonexistent/scarlett-terminal");
    assert!(open_in(missing).is_err());
}

#[test]
fn process_names_with_spaces_and_brackets_do_not_shift_the_fields() {
    assert_eq!(
        Process::parse(7, "7 (a) b (c) S 1 2 3 4 5"),
        Some(Process {
            pid: 7,
            parent: 1,
            group: 2,
            session: 3,
            running: true,
        })
    );
    assert_eq!(
        Process::parse(7, "7 (sh) Z 1 2 3").map(|process| process.running),
        Some(false)
    );
    assert_eq!(Process::parse(7, "garbage"), None);
}
