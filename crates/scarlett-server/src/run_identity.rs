use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use uuid::Uuid;

const MACHINE_ID_FILE: &str = "machine-id";
const LOCK_WAIT: Duration = Duration::from_secs(10);
const LOCK_RETRY: Duration = Duration::from_millis(50);

#[derive(Debug)]
pub struct RunIdentity {
    pub machine: String,
    pub process: String,
    pub root: PathBuf,
    guard: File,
}

impl RunIdentity {
    pub fn load(root: PathBuf, machine_override: Option<String>) -> io::Result<Self> {
        Self::load_with_lock_wait(root, machine_override, LOCK_WAIT)
    }

    fn load_with_lock_wait(
        root: PathBuf,
        machine_override: Option<String>,
        lock_wait: Duration,
    ) -> io::Result<Self> {
        validate_root(&root)?;
        create_root(&root)?;
        let guard = lock_root(&root, lock_wait)?;
        let machine = match machine_override {
            Some(machine) => validate_machine(&machine)?,
            None => load_or_create_machine(&root)?,
        };
        let process = format!("scarlett-server-{}", Uuid::new_v4());
        Ok(Self {
            machine,
            process,
            root,
            guard,
        })
    }
}

#[cfg(unix)]
fn open_root(root: &Path) -> io::Result<File> {
    use rustix::fs::{CWD, Mode, OFlags, ResolveFlags, openat2};

    Ok(File::from(openat2(
        CWD,
        root,
        OFlags::DIRECTORY | OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS,
    )?))
}

#[cfg(not(unix))]
fn open_root(_root: &Path) -> io::Result<File> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "an exclusive run workspace root lock requires Unix; refusing to start two servers on one root",
    ))
}

#[cfg(all(unix, test))]
fn root_is_locked(root: &Path) -> io::Result<bool> {
    match open_root(root)?.try_lock() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

fn lock_root(root: &Path, lock_wait: Duration) -> io::Result<File> {
    let file = open_root(root)?;
    let deadline = Instant::now() + lock_wait;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::Error(error)) => return Err(error),
            Err(TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!(
                            "another live scarlett-server already owns the run workspace root {}; set SCARLETT_RUN_WORKSPACE_ROOT to a root of its own",
                            root.display()
                        ),
                    ));
                }
                std::thread::sleep(LOCK_RETRY);
            }
        }
    }
}

fn validate_root(root: &Path) -> io::Result<()> {
    if !root.is_absolute()
        || root.parent().is_none()
        || root.components().count() > 64
        || root
            .components()
            .any(|component| component == Component::ParentDir)
    {
        return Err(invalid_input("run workspace root must be an absolute normalized path"));
    }
    Ok(())
}

fn create_root(root: &Path) -> io::Result<()> {
    let mut current = PathBuf::new();
    for component in root.components() {
        current.push(component.as_os_str());
        match fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Ok(_) => {
                return Err(invalid_input(format!(
                    "run workspace root component is not a directory: {}",
                    current.display()
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match fs::DirBuilder::new().mode(0o700).create(&current) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        let metadata = fs::symlink_metadata(&current)?;
                        if !metadata.is_dir() || metadata.file_type().is_symlink() {
                            return Err(invalid_input("run workspace root contains a symlink"));
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn validate_machine(machine: &str) -> io::Result<String> {
    if machine.trim().is_empty()
        || machine.len() > 123
        || machine.chars().any(char::is_control)
    {
        return Err(invalid_input(
            "SCARLETT_RUN_ENGINE_MACHINE must be non-empty, at most 123 bytes, and contain no control characters; set it explicitly when the workspace root is shared over a network",
        ));
    }
    Ok(machine.to_owned())
}

fn invalid_input(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.into())
}

fn machine_path(root: &Path) -> PathBuf {
    root.join(MACHINE_ID_FILE)
}

fn parse_machine(bytes: &[u8], path: &Path) -> io::Result<String> {
    let text = std::str::from_utf8(bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("damaged run machine identity {}: not UTF-8; repair it explicitly", path.display()),
        )
    })?;
    let machine = Uuid::parse_str(text).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("damaged run machine identity {}: expected one UUID; repair it explicitly", path.display()),
        )
    })?;
    Ok(machine.hyphenated().to_string())
}

fn read_machine(path: &Path) -> io::Result<String> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("damaged run machine identity {}: expected a regular file", path.display()),
        ));
    }
    parse_machine(&fs::read(path)?, path)
}

fn load_or_create_machine(root: &Path) -> io::Result<String> {
    let path = machine_path(root);
    match read_machine(&path) {
        Ok(machine) => return Ok(machine),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    let machine = Uuid::new_v4().hyphenated().to_string();
    let temporary = root.join(format!(".machine-id.{}.{}.tmp", std::process::id(), Uuid::new_v4()));
    let publish = (|| -> io::Result<String> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(machine.as_bytes())?;
        file.sync_all()?;
        drop(file);
        match fs::hard_link(&temporary, &path) {
            Ok(()) => Ok(machine),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => read_machine(&path),
            Err(error) => Err(error),
        }
    })();
    let cleanup = fs::remove_file(&temporary);
    let directory = File::open(root)?.sync_all();
    match (publish, cleanup, directory) {
        (Ok(machine), Ok(()), Ok(())) => Ok(machine),
        (Ok(_), Err(error), _) | (Ok(_), Ok(()), Err(error)) => Err(error),
        (Err(error), _, _) => Err(error),
    }
}

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier};
    use std::time::Duration;

    use super::RunIdentity;

    #[test]
    fn simultaneous_first_starts_admit_one_holder_and_refuse_the_other() {
        let root = tempfile::tempdir().unwrap();
        let barrier = Arc::new(Barrier::new(2));
        let mut threads: Vec<_> = (0..2)
            .map(|_| {
                let root = root.path().to_path_buf();
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    barrier.wait();
                    RunIdentity::load_with_lock_wait(root, None, Duration::from_millis(150))
                })
            })
            .collect();
        let first = threads.remove(0).join().unwrap();
        let second = threads.remove(0).join().unwrap();
        let (holder, refused) = match (first, second) {
            (Ok(holder), Err(error)) | (Err(error), Ok(holder)) => (holder, error),
            (Ok(_), Ok(_)) => panic!("two live processes share one workspace root"),
            (Err(error), Err(_)) => panic!("first start failed: {error}"),
        };
        assert_eq!(refused.kind(), std::io::ErrorKind::AddrInUse);
        assert!(refused
            .to_string()
            .contains("SCARLETT_RUN_WORKSPACE_ROOT"));
        assert!(super::root_is_locked(root.path()).expect("probe workspace lock"));
        assert!(uuid::Uuid::parse_str(
            &std::fs::read_to_string(root.path().join("machine-id")).unwrap()
        )
        .is_ok());
        let machine = holder.machine.clone();
        let process = holder.process.clone();
        drop(holder);
        let restarted = RunIdentity::load(root.path().to_path_buf(), None).unwrap();
        assert_eq!(restarted.machine, machine);
        assert_ne!(restarted.process, process);
    }

    #[test]
    fn a_live_holder_refuses_a_second_start() {
        let root = tempfile::tempdir().unwrap();
        let holder = RunIdentity::load(root.path().to_path_buf(), None).unwrap();
        let refused = RunIdentity::load_with_lock_wait(
            root.path().to_path_buf(),
            None,
            Duration::from_millis(150),
        )
        .unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::AddrInUse);
        drop(holder);
        RunIdentity::load(root.path().to_path_buf(), None).unwrap();
    }

    #[test]
    fn damaged_machine_file_is_a_startup_error() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("machine-id"), "").unwrap();
        let error = RunIdentity::load(root.path().to_path_buf(), None).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("repair it explicitly"));
        assert_eq!(std::fs::read(root.path().join("machine-id")).unwrap(), b"");
    }
}
