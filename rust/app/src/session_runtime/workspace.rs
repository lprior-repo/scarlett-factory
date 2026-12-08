//! The native workspace host of one live session: the `LocalSandbox` of `@mastra/core`, run
//! through `sandbox_lifecycle`. The factory passes no checkpoint, so checkpoint seeding does not
//! run. Seatbelt is macOS-only and does not apply on Linux.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use factory_live_sessions::sandbox_lifecycle::{
    Hooks, Lifecycle, LifecycleError, Outcome, Provider, Status,
};
use mastra_sandbox::local_sandbox::LocalSandboxSpec;

/// The local provider's calls. Start is `find` then `mkdir -p`: a directory that already exists
/// reattaches (`connected`), a missing one is created. Stop and destroy have no native work:
/// the host tracks no processes or mounts, and the working directory is left on disk.
#[derive(Debug)]
struct LocalProvider {
    working_directory: PathBuf,
}

impl Provider for LocalProvider {
    fn start(&mut self) -> Result<Outcome, String> {
        let existed = match fs::metadata(&self.working_directory) {
            Ok(_) => true,
            Err(error) if error.kind() == ErrorKind::NotFound => false,
            Err(error) => return Err(error.to_string()),
        };
        fs::create_dir_all(&self.working_directory).map_err(|error| error.to_string())?;
        Ok(if existed {
            Outcome::Connected
        } else {
            Outcome::Created
        })
    }

    fn stop(&mut self) -> Result<(), String> {
        Ok(())
    }

    fn destroy(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// The sandbox of one session, rooted at the spec's working directory.
#[derive(Debug)]
pub struct LocalWorkspace {
    lifecycle: Lifecycle,
    provider: LocalProvider,
}

impl LocalWorkspace {
    pub fn new(spec: &LocalSandboxSpec) -> Self {
        Self {
            lifecycle: Lifecycle::new(spec.id.clone()),
            provider: LocalProvider {
                working_directory: PathBuf::from(&spec.working_directory),
            },
        }
    }

    /// Start the sandbox; `hooks.on_start` runs once the provider start has succeeded.
    pub fn start(&mut self, hooks: &mut impl Hooks) -> Result<Outcome, LifecycleError> {
        self.lifecycle.start(&mut self.provider, hooks)
    }

    /// The session's working directory: the root its own skills and files are read from.
    pub fn working_directory(&self) -> &Path {
        &self.provider.working_directory
    }

    /// Whether the sandbox is running. The session's own skills are served only while it runs.
    pub fn is_running(&self) -> bool {
        self.lifecycle.status() == Status::Running
    }
}

/// The hooks of a workspace with no `onStart` setup configured.
#[derive(Debug)]
pub struct NoStartHooks;

impl Hooks for NoStartHooks {
    fn on_start(&mut self, _status: Status, _outcome: Outcome) -> Result<(), String> {
        Ok(())
    }

    fn on_stop(&mut self, _status: Status) -> Result<(), String> {
        Ok(())
    }

    fn on_destroy(&mut self, _status: Status) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    #[derive(Default)]
    struct RecordingHooks {
        started: Vec<(Status, Outcome)>,
    }

    impl Hooks for RecordingHooks {
        fn on_start(&mut self, status: Status, outcome: Outcome) -> Result<(), String> {
            self.started.push((status, outcome));
            Ok(())
        }

        fn on_stop(&mut self, _status: Status) -> Result<(), String> {
            Ok(())
        }

        fn on_destroy(&mut self, _status: Status) -> Result<(), String> {
            Ok(())
        }
    }

    fn spec_at(dir: &std::path::Path) -> LocalSandboxSpec {
        LocalSandboxSpec {
            id: "session-1".to_owned(),
            working_directory: dir.join("session-1").to_string_lossy().into_owned(),
            timeout_ms: 30_000,
            env: BTreeMap::new(),
        }
    }

    #[test]
    fn start_creates_a_missing_working_directory_and_runs_on_start_while_running() {
        let root = tempfile::tempdir().expect("tempdir");
        let spec = spec_at(root.path());
        let mut workspace = LocalWorkspace::new(&spec);
        let mut hooks = RecordingHooks::default();

        let outcome = workspace.start(&mut hooks).expect("start");

        assert_eq!(outcome, Outcome::Created);
        assert!(std::path::Path::new(&spec.working_directory).is_dir());
        assert_eq!(workspace.lifecycle.status(), Status::Running);
        assert_eq!(hooks.started, vec![(Status::Running, Outcome::Created)]);
    }

    #[test]
    fn start_reattaches_an_existing_working_directory_without_removing_it() {
        let root = tempfile::tempdir().expect("tempdir");
        let spec = spec_at(root.path());
        std::fs::create_dir_all(&spec.working_directory).expect("mkdir");
        let marker = std::path::Path::new(&spec.working_directory).join("kept.txt");
        std::fs::write(&marker, "kept").expect("write");
        let mut workspace = LocalWorkspace::new(&spec);

        let outcome = workspace
            .start(&mut NoStartHooks)
            .expect("start over existing directory");

        assert_eq!(outcome, Outcome::Connected);
        assert_eq!(std::fs::read_to_string(marker).expect("read"), "kept");
    }
}
