//! The environment of a scope whose steps run nothing of their own.
//!
//! Scarlett's steps do their work outside Petri, so a scope has no workspace
//! and refuses every process. Workflow text cannot reach a shell through it.
//! This file is Scarlett's, not Petri's.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use executor::{
    AcquireContext, EnvError, EnvHandle, ExecEnv, Executor, ProcessHandle, ProcessSpec,
    ReleaseReport, ScopeOutcome, ScopeSpec,
};
use ir::SandboxInstance;
use smol_str::SmolStr;

const NAME: SmolStr = SmolStr::new_static("none");

#[derive(Clone, Copy, Debug)]
pub struct NoEnvironment;

struct NoEnv {
    grace: Duration,
}

fn refused(operation: &str) -> EnvError {
    EnvError::backend("environment", operation, "this run has no environment")
}

#[async_trait]
impl ExecEnv for NoEnv {
    async fn spawn(&self, _: ProcessSpec) -> Result<Box<dyn ProcessHandle>, EnvError> {
        Err(refused("spawn"))
    }

    fn workspace_path(&self) -> &str {
        "/"
    }

    async fn read_file(&self, _: &Path) -> Result<Option<Vec<u8>>, EnvError> {
        Err(refused("read"))
    }

    async fn write_file(&self, _: &Path, _: &[u8]) -> Result<(), EnvError> {
        Err(refused("write"))
    }

    fn grace(&self) -> Duration {
        self.grace
    }
}

#[async_trait]
impl Executor for NoEnvironment {
    async fn acquire(&self, scope: &ScopeSpec, _: &AcquireContext) -> Result<EnvHandle, EnvError> {
        let sandbox = SandboxInstance {
            provider:          NAME,
            instance:          NAME,
            image:             None,
            snapshot:          None,
            working_directory: SmolStr::new_static("/"),
        };
        let env = Arc::new(NoEnv { grace: scope.grace });
        Ok(EnvHandle::new(scope.id, NAME, sandbox, env, NoEnvironment))
    }

    async fn release(&self, _: EnvHandle, _: ScopeOutcome) -> ReleaseReport {
        ReleaseReport::default()
    }
}
