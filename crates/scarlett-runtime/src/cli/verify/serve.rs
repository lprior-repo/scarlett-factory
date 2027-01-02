//! Long-running mode: answers verification requests from a private directory.
use std::collections::BinaryHeap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::artifacts::{ArtifactStore, access::AuthorizedAccess, rejection::RejectionCode};
use crate::run_start::checkout::exchange::{
    VerificationAnswer, VerificationRequest, VerifiedPackage, VerifiedRepository, VerifierPolicy,
    finish_request, is_leftover_name, is_request_name, private_directory, read_request, request_id,
    request_pending,
};
use crate::sandbox::compiler_image::make_removable;
use clap::Args;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::watch;

use super::{
    Candidate, Rejected, Result, Verification, load_signing_key, report_detailed_rejection,
    run_git, validate_required_tests,
    verify_patch,
};

const POLL: Duration = Duration::from_secs(1);
/// Requests kept waiting. Later arrivals are refused instead of piling up.
const MAX_QUEUED: usize = 64;
/// Answers outlive the longest server wait, then count as uncollected.
const LEFTOVER_AGE: Duration = Duration::from_secs(3600);
const JOB_PREFIX: &str = "verify-";

#[derive(Args)]
pub(super) struct Serve {
    /// Private directory where the server leaves requests.
    #[arg(long, env = "SCARLETT_VERIFICATION_REQUESTS")]
    requests: PathBuf,
    #[arg(long, env = "SCARLETT_VERIFIED_RECEIPTS")]
    receipt_dir: PathBuf,
    /// Operator file naming the repositories, packages and required tests.
    #[arg(long, env = "SCARLETT_VERIFIER_POLICY")]
    policy: PathBuf,
    /// Private directory for temporary checkouts. Emptied of old jobs on start.
    #[arg(long, env = "SCARLETT_VERIFIER_SCRATCH")]
    scratch: PathBuf,
    #[arg(long, env = "SCARLETT_ARTIFACT_STORE")]
    store: PathBuf,
    #[arg(long, env = "SCARLETT_CARGO")]
    cargo: PathBuf,
    #[arg(long, env = "SCARLETT_RUSTC")]
    rustc: PathBuf,
    #[arg(long, env = "SCARLETT_VERIFIER_SIGNING_KEY")]
    signing_key: PathBuf,
}

struct Shutdown {
    terminate: Signal,
    interrupt: Signal,
}

impl Shutdown {
    async fn requested(&mut self) {
        tokio::select! {
            _ = self.terminate.recv() => {}
            _ = self.interrupt.recv() => {}
        }
    }
}

struct Verifier {
    options: Serve,
    requests: PathBuf,
    receipts: PathBuf,
    scratch: PathBuf,
    policy: VerifierPolicy,
    contract_pool: Option<sqlx::PgPool>,
}

/// A request that was refused before or during verification.
struct Refusal {
    code: RejectionCode,
    detail: String,
}

fn refuse<T>(code: RejectionCode, detail: impl Into<String>) -> Result<T, Refusal> {
    Err(Refusal {
        code,
        detail: detail.into(),
    })
}

/// Sources, tests and artifact scope, all taken from the operator's policy.
struct Approved<'a> {
    repository: &'a VerifiedRepository,
    package: &'a VerifiedPackage,
    access: AuthorizedAccess,
}

pub(super) async fn run(options: Serve) -> Result<()> {
    let mut shutdown = Shutdown {
        terminate: signal(SignalKind::terminate())?,
        interrupt: signal(SignalKind::interrupt())?,
    };
    let verifier = Verifier::open(options)?;
    // Held for the life of the process: two loops would race on one receipt.
    let lock = fs::File::open(&verifier.requests)?;
    lock.try_lock()
        .map_err(|_| "another verifier is already serving this request directory")?;
    verifier.remove_old_jobs().await?;
    eprintln!("Independent verifier is serving requests");
    loop {
        let next = verifier.next_request()?;
        let Some(id) = next else {
            tokio::select! {
                () = shutdown.requested() => return Ok(()),
                () = tokio::time::sleep(POLL) => continue,
            }
        };
        if !verifier.serve_request(&id, &mut shutdown).await? {
            return Ok(());
        }
        // Git helpers of a killed verifier can outlive the startup cleanup and
        // create their job directory again.
        verifier.remove_old_jobs().await?;
    }
}

impl Verifier {
    fn open(options: Serve) -> Result<Self> {
        let requests = private_directory(&options.requests, "SCARLETT_VERIFICATION_REQUESTS")?;
        let receipts = private_directory(&options.receipt_dir, "SCARLETT_VERIFIED_RECEIPTS")?;
        let scratch = private_directory(&options.scratch, "SCARLETT_VERIFIER_SCRATCH")?;
        let store = private_directory(&options.store, "SCARLETT_ARTIFACT_STORE")?;
        load_signing_key(&options.signing_key)?;
        let key = options.signing_key.canonicalize()?;
        let roots = [&requests, &receipts, &scratch, &store];
        for (index, root) in roots.iter().enumerate() {
            if key.starts_with(root) {
                return Err(
                    "signing key must be outside every directory the verifier shares".into(),
                );
            }
            if roots
                .iter()
                .skip(index + 1)
                .any(|other| root.starts_with(other) || other.starts_with(root))
            {
                return Err(
                    "requests, receipts, scratch and artifact store must be separate directories"
                        .into(),
                );
            }
        }
        let policy = VerifierPolicy::load(&options.policy)?;
        for package in policy
            .repositories()
            .iter()
            .flat_map(VerifiedRepository::packages)
        {
            validate_required_tests(&package.required_tests)
                .map_err(|_| "verifier policy has an invalid required test list")?;
            for file in package.holdout_files() {
                let file = file
                    .canonicalize()
                    .map_err(|_| "holdout test is unavailable")?;
                if roots.iter().any(|root| file.starts_with(root)) {
                    return Err(
                        "holdout tests must be outside every directory the verifier shares".into(),
                    );
                }
            }
            package.read_holdouts()?;
        }
        let repository_toolchains = policy
            .repositories()
            .iter()
            .filter_map(VerifiedRepository::toolchain)
            .flat_map(|toolchain| [&toolchain.cargo, &toolchain.rustc]);
        for executable in [&options.cargo, &options.rustc]
            .into_iter()
            .chain(repository_toolchains)
        {
            if !executable.is_absolute() || !executable.is_file() {
                return Err(
                    "SCARLETT_CARGO, SCARLETT_RUSTC and policy toolchains must name absolute executables".into(),
                );
            }
        }
        let contract_pool = super::test_integrity::open_contract_pool()?;
        Ok(Self {
            options,
            requests,
            receipts,
            scratch,
            policy,
            contract_pool,
        })
    }

    /// Clears what an earlier process left behind. Only call it between
    /// requests. A job that cannot be cleared costs disk space, not service.
    async fn remove_old_jobs(&self) -> io::Result<()> {
        for entry in fs::read_dir(&self.scratch)? {
            let entry = entry?;
            if !entry.file_name().to_string_lossy().starts_with(JOB_PREFIX) {
                continue;
            }
            // Sandbox processes of a killed verifier may still be exiting and
            // writing here, which makes the first removal fail. A loaded host
            // can keep them exiting far longer than a fixed count of tries,
            // so keep retrying against a deadline instead.
            let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
            loop {
                match discard(&entry.path()) {
                    Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {
                        if tokio::time::Instant::now() >= deadline {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                    _ => break,
                }
            }
            report_leftover(&entry.path());
        }
        Ok(())
    }

    /// Returns the oldest request, after clearing unusable or excess files.
    fn next_request(&self) -> Result<Option<String>> {
        // Holds the oldest requests; the newest of them is on top.
        let mut queue: BinaryHeap<(SystemTime, String)> = BinaryHeap::new();
        for entry in fs::read_dir(&self.requests)? {
            let entry = entry?;
            let name = entry.file_name();
            let text = name.to_string_lossy();
            // The server may withdraw a file while it is being listed.
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            if metadata.is_dir() {
                continue;
            }
            let modified = metadata.modified()?;
            if is_leftover_name(&text) {
                if modified.elapsed().is_ok_and(|age| age > LEFTOVER_AGE) {
                    remove(&entry.path())?;
                }
                continue;
            }
            if !is_request_name(&text) {
                continue;
            }
            let Some(id) = request_id(&text) else {
                eprintln!("Removed a request with an invalid name");
                remove(&entry.path())?;
                continue;
            };
            queue.push((modified, id.to_owned()));
            if queue.len() > MAX_QUEUED
                && let Some((_, newest)) = queue.pop()
            {
                self.answer(
                    &newest,
                    refuse(
                        RejectionCode::VerificationFailed,
                        "the verification queue is full",
                    ),
                )?;
            }
        }
        Ok(queue.into_iter().min().map(|(_, id)| id))
    }

    fn answer(&self, id: &str, result: Result<(), Refusal>) -> Result<()> {
        let answer = match result {
            Ok(()) => {
                eprintln!("Request {id}: receipt issued");
                VerificationAnswer::Issued
            }
            Err(Refusal { code, detail }) => {
                eprintln!("Request {id}: {}: {detail}", code.as_str());
                VerificationAnswer::Rejected { code, detail }
            }
        };
        // Repeating a request that cannot be retired would never end.
        finish_request(&self.requests, id, &answer)
            .map_err(|error| format!("could not finish a verification request: {error}").into())
    }

    /// Verifies one request. Returns false when the process should stop, in
    /// which case the request stays queued for the next start.
    async fn serve_request(&self, id: &str, shutdown: &mut Shutdown) -> Result<bool> {
        let (cancel, cancelled) = watch::channel(false);
        let mut stopping = false;
        let mut withdrawn = false;
        let result = {
            let work = self.verify(id, cancelled);
            tokio::pin!(work);
            loop {
                tokio::select! {
                    result = &mut work => break result,
                    () = shutdown.requested(), if !stopping => {
                        stopping = true;
                        cancel.send_replace(true);
                    }
                    () = tokio::time::sleep(POLL), if !*cancel.borrow() => {
                        if !request_pending(&self.requests, id) {
                            eprintln!("Request {id}: withdrawn");
                            withdrawn = true;
                            cancel.send_replace(true);
                        }
                    }
                }
            }
        };
        if stopping && result.is_err() {
            return Ok(false);
        }
        if !withdrawn {
            self.answer(id, result)?;
        }
        Ok(!stopping)
    }

    async fn verify(&self, id: &str, cancel: watch::Receiver<bool>) -> Result<(), Refusal> {
        let request = match read_request(&self.requests, id, chrono::Utc::now().timestamp()) {
            Ok(request) => request,
            Err(RejectionCode::Expiry) => {
                return refuse(
                    RejectionCode::Expiry,
                    "the request is outside its time window",
                );
            }
            Err(code) => return refuse(code, "the request is malformed"),
        };
        let approved = self.approve(&request)?;
        let patch = ArtifactStore::open(&self.options.store)
            .and_then(|store| store.get_scoped(&request.artifact_id, &approved.access));
        let Ok(patch) = patch else {
            return refuse(
                RejectionCode::Mismatch,
                "the patch artifact is not stored for this repository",
            );
        };
        match self.run_candidate(&request, &approved, patch, cancel).await {
            Ok(()) => Ok(()),
            Err(error) => match error.downcast_ref::<Rejected>() {
                Some(rejected) => refuse(
                    rejected.code(),
                    rejected
                        .detail
                        .as_deref()
                        .unwrap_or("independent verification did not pass"),
                ),
                None => {
                    eprintln!("Request {id}: {error}");
                    refuse(
                        RejectionCode::VerificationFailed,
                        "verification could not be completed; see the verifier log",
                    )
                }
            },
        }
    }

    /// Checks every claim that decides what is built against operator policy.
    fn approve(&self, request: &VerificationRequest) -> Result<Approved<'_>, Refusal> {
        let Some(repository) = self.policy.repository(&request.repository) else {
            return refuse(
                RejectionCode::Authority,
                "the repository is not in the verifier policy",
            );
        };
        let Some(package) = repository.package(&request.package) else {
            return refuse(
                RejectionCode::ManifestPolicy,
                "the package is not permitted for this repository",
            );
        };
        // Any object in the mirror can be named, including a pushed candidate
        // with weakened tests. Only accepted history is a trusted base.
        if run_git(
            repository.mirror_path(),
            &[
                "merge-base",
                "--is-ancestor",
                &request.base,
                repository.trusted_ref(),
            ],
        )
        .is_err()
        {
            return refuse(
                RejectionCode::Stale,
                "the base commit is not on the trusted branch of the verifier mirror",
            );
        }
        let Ok(access) = repository.artifact_access() else {
            return refuse(
                RejectionCode::Authority,
                "the verifier policy has no usable artifact scope",
            );
        };
        Ok(Approved {
            repository,
            package,
            access,
        })
    }

    async fn contract_evidence(
        &self,
        request: &VerificationRequest,
        approved: &Approved<'_>,
    ) -> Result<(Vec<super::ApprovedTestChange>, Option<crate::run_start::checkout::exchange::Holdout>)> {
        let result = match &self.contract_pool {
            Some(pool) => super::test_integrity::load_approvals(pool, &approved.access, request).await,
            None if request.contract_test.is_none() => Ok((Vec::new(), None)),
            None => Err("locked contract verification requires the verifier database"),
        };
        result.map_err(|error| report_detailed_rejection(
            &self.options.store, RejectionCode::Authority, Some(error.to_owned()),
        ))
    }

    async fn run_candidate(
        &self,
        request: &VerificationRequest,
        approved: &Approved<'_>,
        patch: Vec<u8>,
        cancel: watch::Receiver<bool>,
    ) -> Result<()> {
        let job = Job(tempfile::Builder::new()
            .prefix(JOB_PREFIX)
            .tempdir_in(&self.scratch)?
            .keep());
        let checkout = job.0.join("source");
        let work = job.0.join("work");
        let cache = job.0.join("evidence");
        fs::create_dir(&work)?;
        clone_base(approved.repository.mirror_path(), &checkout, &request.base)?;
        // An older receipt for the same tree belongs to another lease.
        for extension in ["json", "sig"] {
            remove(&self.receipts.join(format!("{}.{extension}", request.tree)))?;
        }
        let (cargo, rustc) = match approved.repository.toolchain() {
            Some(toolchain) => (toolchain.cargo.clone(), toolchain.rustc.clone()),
            None => (self.options.cargo.clone(), self.options.rustc.clone()),
        };
        let (approved_test_changes, contract_test) = self.contract_evidence(request, approved).await?;
        let (org, project) = approved.repository.project_scope();
        let recorder = self.contract_pool.as_ref().map(|pool| super::observations::Recorder {
            pool, org, project, request,
        });
        if let Some(recorder) = &recorder { recorder.expected_clauses().await?; }
        let regressions = match &recorder {
            Some(recorder) => recorder.regressions().await?,
            None => Vec::new(),
        };
        let private = approved.package.rotated_cases(&regressions)?;
        let mut holdouts = Vec::with_capacity(private.len() + regressions.len() + 1);
        holdouts.extend(contract_test);
        holdouts.extend(regressions);
        holdouts.extend(private);
        verify_patch(
            Verification {
                checkout,
                base: request.base.clone(),
                tree: request.tree.clone(),
                package: approved.package.name.clone(),
                cache,
                store: self.options.store.clone(),
                cargo,
                rustc,
                require_tests: approved.package.required_tests.clone(),
                editable: approved.package.editable().to_vec(),
                signing_key: Some(self.options.signing_key.clone()),
                receipt_dir: Some(self.receipts.clone()),
                task_id: Some(request.task_id.clone()),
                generation: Some(request.generation),
                worker_id: Some(request.worker_id.clone()),
                author_id: Some(request.worker_id.clone()),
                repository: Some(request.repository.clone()),
                branch: Some(request.branch.clone()),
            },
            Candidate {
                patch,
                access: &approved.access,
                expected_passed: Some(request.passed),
                holdouts,
                recorder,
                policy_package: Some(approved.package),
                cache_authority: None,
                approved_test_changes,
                moon_ci: approved.repository.moon_ci(),
            },
            &work,
            cancel,
        )
        .await?;
        Ok(())
    }
}

fn clone_base(mirror: &Path, checkout: &Path, base: &str) -> Result<()> {
    let parent = checkout
        .parent()
        .ok_or("verification checkout has no parent")?;
    let source = mirror.to_str().ok_or("non-UTF8 path")?;
    let target = checkout
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("non-UTF8 path")?;
    run_git(
        parent,
        &[
            "clone",
            "--no-local",
            "--no-checkout",
            "--no-tags",
            "--",
            source,
            target,
        ],
    )?;
    run_git(checkout, &["checkout", "--detach", base])?;
    Ok(())
}

/// Scratch space of one request. Tests may leave directories in it that even
/// their owner cannot delete without changing the mode first.
struct Job(PathBuf);

impl Drop for Job {
    fn drop(&mut self) {
        let _ = discard(&self.0);
        report_leftover(&self.0);
    }
}

fn discard(path: &Path) -> io::Result<()> {
    make_removable(path);
    fs::remove_dir_all(path)
}

fn report_leftover(path: &Path) {
    if fs::symlink_metadata(path).is_ok() {
        eprintln!("Could not remove {}; delete it by hand", path.display());
    }
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}
