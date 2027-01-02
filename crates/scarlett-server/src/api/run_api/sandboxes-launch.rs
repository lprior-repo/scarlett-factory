use std::sync::Arc;

use sandbox_driver::{Error, ExecControls, ExecResult, ExecSpec, Termination};
use scarlett_runtime::flow::steps::remote::{
    RemoteCommand, RemoteFailure, RemoteLauncher, RemoteOutcome,
};
use sqlx::PgPool;
use uuid::Uuid;

use super::run_api::run_environment::{
    EnvironmentResolutionError, ResolvedRunEnvironment, ResolvedSandboxEnvironment,
    RunEnvironmentResolver,
};
use super::run_api_sandboxes_driver::DriverProviders;
use crate::units::run_api_sandboxes_trusted_worker::TrustedWorkerLauncher;
use super::run_api_sandboxes_provision::EnsureSandboxError;
use crate::units::contract::ProjectScope;

pub(crate) struct RunSandboxLauncher {
    pool: PgPool,
    resolver: Arc<dyn RunEnvironmentResolver>,
    drivers: DriverProviders,
    local_enabled: bool,
    trusted: Result<Option<Arc<TrustedWorkerLauncher>>, RemoteFailure>,
}

impl RunSandboxLauncher {
    pub(crate) fn new(pool: PgPool, resolver: Arc<dyn RunEnvironmentResolver>, local_enabled: bool) -> Self {
        let trusted = TrustedWorkerLauncher::from_environment(pool.clone())
            .map(|launcher| launcher.map(Arc::new));
        Self {
            drivers: DriverProviders::new(pool.clone()),
            pool,
            resolver,
            local_enabled,
            trusted,
        }
    }

    async fn scope(&self, run_id: Uuid) -> Result<ProjectScope, RemoteFailure> {
        let rows = sqlx::query_as::<_, (String, String)>(
            "WITH RECURSIVE lineage AS (
                SELECT run_id, parent_run, project_id, 0 AS depth FROM flow.run
                WHERE run_id=$1 AND status='running'
                UNION ALL
                SELECT p.run_id, p.parent_run, p.project_id, l.depth+1
                FROM lineage l JOIN flow.run p ON p.run_id=l.parent_run AND p.project_id=l.project_id
                WHERE l.depth < 8
             )
             SELECT DISTINCT m.org, m.project_id FROM lineage l
             JOIN public.scarlett_api_runs m ON m.run_id=l.run_id AND m.project_id=l.project_id",
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|_| RemoteFailure::Retry)?;
        let row = match rows.len() {
            0 => return Err(RemoteFailure::RunEnded),
            1 => rows.into_iter().next().ok_or(RemoteFailure::RunEnded)?,
            _ => return Err(RemoteFailure::Permanent("run scope is ambiguous")),
        };
        let project = Uuid::parse_str(&row.1).map_err(|_| RemoteFailure::RunEnded)?;
        Ok(ProjectScope::new(row.0, project))
    }
}

fn permit_dry_run(dry_run: bool, local_enabled: bool) -> Result<(), RemoteFailure> {
    if dry_run && !local_enabled {
        return Err(RemoteFailure::LocalForbidden);
    }
    Ok(())
}

fn placement(
    resolution: ResolvedRunEnvironment,
) -> Result<Option<ResolvedSandboxEnvironment>, RemoteFailure> {
    match resolution {
        ResolvedRunEnvironment::Local { allow_local: true } => Ok(None),
        ResolvedRunEnvironment::Local { allow_local: false } => Err(RemoteFailure::LocalForbidden),
        ResolvedRunEnvironment::Remote { environment } => Ok(Some(environment)),
    }
}

fn decide(
    resolution: Result<ResolvedRunEnvironment, EnvironmentResolutionError>,
) -> Result<Option<ResolvedSandboxEnvironment>, RemoteFailure> {
    placement(resolution.map_err(resolve_failure)?)
}

fn resolve_failure(error: EnvironmentResolutionError) -> RemoteFailure {
    match error {
        EnvironmentResolutionError::NotFound => {
            RemoteFailure::Permanent("run environment is not pinned")
        }
        EnvironmentResolutionError::Invalid => {
            RemoteFailure::Permanent("run environment is invalid")
        }
        EnvironmentResolutionError::Unavailable => RemoteFailure::Retry,
    }
}

fn ensure_failure(error: EnsureSandboxError) -> RemoteFailure {
    match error {
        EnsureSandboxError::Retry => RemoteFailure::Retry,
        EnsureSandboxError::Permanent(message) => RemoteFailure::Permanent(message),
        EnsureSandboxError::RunEnded => RemoteFailure::RunEnded,
    }
}

fn exec_spec(command: &RemoteCommand, working_directory: &str) -> Result<ExecSpec, RemoteFailure> {
    if working_directory.is_empty() {
        return Err(RemoteFailure::Permanent("sandbox working directory is empty"));
    }
    let mut spec = ExecSpec::new(command.program.clone());
    spec.args = command.args.clone();
    spec.timeout = Some(command.deadline);
    spec.env = command.environment.clone();
    let base = working_directory.trim_end_matches('/');
    spec.working_dir = Some(match &command.cwd {
        Some(cwd) if cwd != "." => format!("{base}/{cwd}"),
        _ if base.is_empty() => "/".to_owned(),
        _ => base.to_owned(),
    });
    Ok(spec)
}

fn exec_outcome(result: ExecResult, output_limit: usize) -> Result<RemoteOutcome, RemoteFailure> {
    if result.stdout.len().saturating_add(result.stderr.len()) > output_limit {
        return Err(RemoteFailure::OutputLimit);
    }
    match result.termination {
        Termination::Exited => Ok(RemoteOutcome {
            stdout: result.stdout,
            stderr: result.stderr,
            exit_code: result.exit_code,
        }),
        Termination::TimedOut => Err(RemoteFailure::TimedOut),
        Termination::Cancelled => Err(RemoteFailure::Cancelled),
        Termination::Killed => Err(RemoteFailure::Killed),
        _ => Err(RemoteFailure::Retry),
    }
}

impl RunSandboxLauncher {
    async fn execute(
        &self,
        scope: &ProjectScope,
        run_id: Uuid,
        environment: &ResolvedSandboxEnvironment,
        command: RemoteCommand,
    ) -> Result<RemoteOutcome, RemoteFailure> {
        let output_limit = command.output_limit;
        let ensured = self
            .drivers
            .ensure_run_sandbox(scope, run_id, environment)
            .await
            .map_err(ensure_failure)?;
        let spec = exec_spec(&command, &ensured.record.working_directory)?;
        let sandbox = self
            .drivers
            .attach(scope, &ensured.record)
            .await
            .map_err(|_| RemoteFailure::Retry)?;
        let controls = ExecControls {
            term: Some(command.cancel),
            kill: Some(command.kill),
            retained_output_limit: Some(output_limit),
            ..ExecControls::default()
        };
        let result = match sandbox.exec().run_streaming(&spec, controls).await {
            Ok(streamed) => {
                if streamed.stdout_capture.truncated
                    || streamed.stderr_capture.truncated
                    || streamed.output_loss.is_lossy()
                {
                    return Err(RemoteFailure::Retry);
                }
                if streamed.stdout_capture.omitted_bytes != 0
                    || streamed.stderr_capture.omitted_bytes != 0
                {
                    return Err(RemoteFailure::OutputLimit);
                }
                streamed.result
            }
            Err(Error::Unsupported { .. }) => sandbox
                .exec()
                .run(&spec)
                .await
                .map_err(|_| RemoteFailure::Retry)?,
            Err(_) => return Err(RemoteFailure::Retry),
        };
        exec_outcome(result, output_limit)
    }
}

impl RemoteLauncher for RunSandboxLauncher {
    fn launch<'a>(
        &'a self,
        command: RemoteCommand,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<RemoteOutcome, RemoteFailure>> + Send + 'a>,
    > {
        Box::pin(async move {
            let scope = self.scope(command.run_id).await?;
            let run_scope = scarlett_runtime::api_runs::Scope::new(scope.org_id(), scope.project_id().to_string())
                .map_err(|_| RemoteFailure::RunEnded)?;
            let settings = scarlett_runtime::api_runs::run_settings::resolve_scoped(&self.pool, &run_scope, command.run_id)
                .await.map_err(|_| RemoteFailure::RunEnded)?;
            let dry_run = settings.dry_run;
            permit_dry_run(dry_run, self.local_enabled)?;
            if dry_run {
                return Err(RemoteFailure::LocalSelected);
            }
            if !dry_run && let Some(trusted) = self.trusted.as_ref().map_err(|error| *error)? {
                return trusted.launch(command).await;
            }
            let environment = decide(
                self.resolver
                    .resolve_run_environment(&scope, command.run_id)
                    .await,
            )?;
            match environment {
                Some(environment) => {
                    self.execute(&scope, command.run_id, &environment, command)
                        .await
                }
                None => Err(RemoteFailure::LocalSelected),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::Duration;

    fn command() -> RemoteCommand {
        RemoteCommand {
            run_id: Uuid::nil(),
            program: "/usr/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "echo hi".to_owned()],
            cwd: Some("sub".to_owned()),
            environment: BTreeMap::from([("MY_VAR".to_owned(), "a b".to_owned())]),
            deadline: Duration::from_secs(30),
            output_limit: 1024,
            cancel: tokio_util::sync::CancellationToken::new(),
            kill: tokio_util::sync::CancellationToken::new(),
        }
    }

    #[test]
    fn container_command_receives_run_identity_over_step_conflicts() {
        let pinned = BTreeMap::from([
            ("GIT_AUTHOR_NAME".to_owned(), "Run Author".to_owned()),
            ("GIT_AUTHOR_EMAIL".to_owned(), "run@example.invalid".to_owned()),
            ("GIT_COMMITTER_NAME".to_owned(), "Run Author".to_owned()),
            ("GIT_COMMITTER_EMAIL".to_owned(), "run@example.invalid".to_owned()),
        ]);
        let command = scarlett_runtime::flow::steps::remote::command(
            Uuid::nil(),
            &serde_json::json!({"command":"env", "env": {
                "GIT_AUTHOR_NAME":"old", "GIT_AUTHOR_EMAIL":"old",
                "GIT_COMMITTER_NAME":"old", "GIT_COMMITTER_EMAIL":"old", "OTHER":"kept"
            }}),
            &pinned,
        ).unwrap();
        let spec = exec_spec(&command, "/workspace").unwrap();
        for key in ["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"] {
            assert_eq!(spec.env.get(key).map(String::as_str), Some("Run Author"));
        }
        for key in ["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"] {
            assert_eq!(spec.env.get(key).map(String::as_str), Some("run@example.invalid"));
        }
        assert_eq!(spec.env.get("OTHER").map(String::as_str), Some("kept"));
    }

    #[test]
    fn exec_spec_carries_environment_out_of_arguments() {
        let spec = exec_spec(&command(), "/workspace/").unwrap();
        assert_eq!(spec.program, "/usr/bin/sh");
        assert_eq!(spec.args, ["-c", "echo hi"]);
        assert_eq!(spec.env.get("MY_VAR").map(String::as_str), Some("a b"));
        assert_eq!(spec.working_dir.as_deref(), Some("/workspace/sub"));
        assert_eq!(spec.timeout, Some(Duration::from_secs(30)));
        assert!(!spec.args.iter().any(|arg| arg.contains("MY_VAR")));
        let root = exec_spec(
            &RemoteCommand {
                cwd: Some(".".to_owned()),
                ..command()
            },
            "/workspace/",
        ).unwrap();
        assert_eq!(root.working_dir.as_deref(), Some("/workspace"));
        let filesystem_root = exec_spec(&RemoteCommand { cwd: None, ..command() }, "/").unwrap();
        assert_eq!(filesystem_root.working_dir.as_deref(), Some("/"));
        assert!(matches!(exec_spec(&command(), ""), Err(RemoteFailure::Permanent(_))));
        assert!(matches!(exec_spec(&RemoteCommand { cwd: None, ..command() }, ""), Err(RemoteFailure::Permanent(_))));
    }

    #[test]
    fn exec_results_map_to_typed_failures() {
        let mut result = ExecResult::new(Termination::Exited, Some(0), Duration::ZERO);
        result.stdout = b"ok".to_vec();
        let outcome = exec_outcome(result.clone(), 1024).unwrap();
        assert_eq!(outcome.exit_code, Some(0));
        assert_eq!(outcome.stdout.as_slice(), b"ok");
        assert!(matches!(
            exec_outcome(
                ExecResult::new(Termination::TimedOut, Some(0), Duration::ZERO),
                1024
            ),
            Err(RemoteFailure::TimedOut)
        ));
        assert!(matches!(
            exec_outcome(
                ExecResult::new(Termination::Cancelled, None, Duration::ZERO),
                1024
            ),
            Err(RemoteFailure::Cancelled)
        ));
        assert!(matches!(
            exec_outcome(
                ExecResult::new(Termination::Killed, None, Duration::ZERO),
                1024
            ),
            Err(RemoteFailure::Killed)
        ));
        let mut flooded = ExecResult::new(Termination::Exited, Some(0), Duration::ZERO);
        flooded.stdout = vec![0; 1024];
        flooded.stderr = vec![0; 1];
        assert!(matches!(
            exec_outcome(flooded, 1024),
            Err(RemoteFailure::OutputLimit)
        ));
    }

    #[test]
    fn dry_run_cannot_bypass_disabled_local_execution() {
        assert_eq!(permit_dry_run(true, false), Err(RemoteFailure::LocalForbidden));
        assert_eq!(permit_dry_run(true, true), Ok(()));
        assert_eq!(permit_dry_run(false, false), Ok(()));
    }

    #[test]
    fn local_policy_is_the_only_explicit_fallback() {
        assert!(matches!(
            placement(ResolvedRunEnvironment::Local { allow_local: true }),
            Ok(None)
        ));
        assert_eq!(
            placement(ResolvedRunEnvironment::Local { allow_local: false }).unwrap_err(),
            RemoteFailure::LocalForbidden
        );
    }

    #[test]
    fn resolution_errors_never_select_local() {
        assert_eq!(
            decide(Err(EnvironmentResolutionError::Unavailable)).unwrap_err(),
            RemoteFailure::Retry
        );
        assert!(matches!(
            decide(Err(EnvironmentResolutionError::NotFound)),
            Err(RemoteFailure::Permanent(_))
        ));
        assert!(matches!(
            decide(Err(EnvironmentResolutionError::Invalid)),
            Err(RemoteFailure::Permanent(_))
        ));
    }

    #[test]
    fn explicit_local_allowance_is_the_only_local_outcome() {
        assert!(matches!(
            decide(Ok(ResolvedRunEnvironment::Local { allow_local: true })),
            Ok(None)
        ));
        assert_eq!(
            decide(Ok(ResolvedRunEnvironment::Local { allow_local: false })).unwrap_err(),
            RemoteFailure::LocalForbidden
        );
    }
}
