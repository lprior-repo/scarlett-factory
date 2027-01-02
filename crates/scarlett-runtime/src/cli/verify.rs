//! Independently verifies an operator-controlled checkout and can issue a signed receipt.
//! Signing identity is derived from the configured verifier key, never supplied by the builder.
use std::error::Error;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::artifacts::{
    ArtifactStore, MAX_ARTIFACT_BYTES,
    access::AuthorizedAccess,
    rejection::{
        CargoVerificationCommand, RejectionCode, RejectionHistory,
        TrustedTestPolicy as TrustedPolicy, VerificationRejection, validate_required_tests,
    },
};
use crate::run_start::checkout::{
    candidate::{EditRules, FixedPaths, TrustedBuild},
    exchange::Holdout,
};
use crate::sandbox::{
    AllowedRoots, DEFAULT_STAGING_LIMIT_BYTES, JobOutcome, JobRequest, JobSpec, JobStatus,
    ResourceLimits, Toolchain, supervisor,
};
use clap::{Args, Parser, Subcommand};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::json;

mod holdouts;
mod observations;
#[cfg(test)]
mod holdout_tests;
mod gate;
pub use gate::permitted_steps;
pub(crate) mod gate_policy;
mod patch;
mod serve;
mod test_integrity;
#[cfg(test)]
mod tests;

use patch::verify_patch;
use scarlett_core::contract_clauses::ApprovedTestChange;

type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;

const TRUSTED_POLICY_FILE: &str = ".scarlett-verification-policy.json";

#[derive(Args)]
struct Verification {
    #[arg(long)]
    checkout: PathBuf,
    #[arg(long)]
    base: String,
    #[arg(long)]
    tree: String,
    #[arg(long)]
    package: String,
    #[arg(long)]
    cache: PathBuf,
    #[arg(long, env = "SCARLETT_ARTIFACT_STORE")]
    store: PathBuf,
    #[arg(long, env = "SCARLETT_CARGO")]
    cargo: PathBuf,
    #[arg(long, env = "SCARLETT_RUSTC")]
    rustc: PathBuf,
    /// Mandatory test name that must run exactly once and pass in the
    /// unfiltered Cargo output. Repeatable. Absent keeps generic verification.
    #[arg(long = "require-test")]
    require_tests: Vec<String>,
    /// Path pattern that the candidate may change. Repeatable. Without it: the
    /// `*.rs` files in the `src` directory of the package.
    #[arg(long)]
    editable: Vec<String>,
    #[arg(long, env = "SCARLETT_VERIFIER_SIGNING_KEY")]
    signing_key: Option<PathBuf>,
    #[arg(long)]
    receipt_dir: Option<PathBuf>,
    #[arg(long)]
    task_id: Option<String>,
    #[arg(long)]
    generation: Option<u64>,
    #[arg(long)]
    worker_id: Option<String>,
    #[arg(long)]
    author_id: Option<String>,
    #[arg(long)]
    repository: Option<String>,
    #[arg(long)]
    branch: Option<String>,
}

#[derive(Parser)]
struct Cli {
    #[command(subcommand)]
    command: Operation,
}

#[derive(Subcommand)]
#[allow(
    clippy::large_enum_variant,
    reason = "moved once per call; boxing would add an allocation"
)]
enum Operation {
    Verify(Verification),
    Keygen(Keygen),
    /// Answer verification requests until stopped.
    Serve(serve::Serve),
    TrustCaller(TrustCaller),
    #[command(about = "Enroll an independent verifier in an initialized database")]
    EnrollWorker(EnrollWorker),
    #[command(about = "Revoke an enrolled verifier for a project")]
    RevokeWorker(Worker),
}

#[derive(Args)]
struct Worker {
    #[arg(long)]
    project: String,
    #[arg(long)]
    worker: String,
    #[arg(long, env = "DATABASE_URL", hide_env_values = true)]
    database_url: String,
}

#[derive(Args)]
struct EnrollWorker {
    #[command(flatten)]
    identity: Worker,
    #[arg(long, env = "SCARLETT_VERIFIER_PUBLIC_KEY")]
    public_key: PathBuf,
}

impl Worker {
    async fn update(self, key: Option<&Path>) -> Result<()> {
        use crate::pg::worker_keys::{register_worker_key, revoke_worker_key};
        if [&self.project, &self.worker].into_iter().any(|id| {
            id.is_empty() || id.len() > 128 || id.trim() != id || id.chars().any(char::is_control)
        }) {
            return Err("project and worker must be nonblank identifiers of at most 128 bytes".into());
        }
        let pool = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect(&self.database_url)
            .await?;
        let now = chrono::Utc::now().timestamp_millis();
        if let Some(path) = key {
            let bytes = read_public_key(path)?;
            let version = register_worker_key(&pool, &self.project, &self.worker, &bytes, now).await?;
            println!("Enrolled verifier {version}");
        } else if !revoke_worker_key(&pool, &self.project, &self.worker, now).await? {
            return Err("no active verifier enrollment for this project and worker".into());
        }
        Ok(())
    }
}

#[derive(Args)]
struct TrustCaller {
    #[arg(long, env = "SCARLETT_ARTIFACT_STORE")]
    store: PathBuf,
    #[arg(long, env = "SCARLETT_ARTIFACT_CALLER_PUBLIC_KEY")]
    public_key: PathBuf,
}

#[derive(Args)]
struct Keygen {
    #[arg(long)]
    private_key: PathBuf,
    #[arg(long)]
    public_key: PathBuf,
}

fn validate_manifest(
    contents: &str,
    package: &str,
    requested: &[String],
) -> Result<(), RejectionCode> {
    let policy = TrustedPolicy::parse(contents, package)?;
    validate_required_tests(requested)?;
    if policy
        .required_tests
        .iter()
        .any(|test| !requested.contains(test))
    {
        return Err(RejectionCode::RequiredTestMissing);
    }
    Ok(())
}

fn run_git(directory: &Path, args: &[&str]) -> Result<String> {
    #[expect(
        clippy::disallowed_methods,
        reason = "the verifier runs pinned Git and Cargo binaries itself"
    )]
    let output = Command::new("/usr/bin/setpriv")
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(directory)
        .args([
            "--pdeathsig",
            "TERM",
            "--",
            "/usr/bin/git",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .output()?;
    if !output.status.success() {
        return Err("independent Git check failed".into());
    }
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

impl Verification {
    fn git(&self, args: &[&str]) -> Result<String> {
        run_git(&self.checkout, args)
    }

    fn check(&self, tree: &str) -> Result<()> {
        if self.git(&["rev-parse", "HEAD"])? != self.base
            || self.git(&["write-tree"])? != tree
            || !self
                .git(&["ls-files", "--modified", "--deleted", "--others"])?
                .is_empty()
        {
            return Err("independent checkout differs from the pinned inputs".into());
        }
        Ok(())
    }

    /// Reads the edit rules from the trusted base, before the patch is applied.
    async fn edit_rules(
        &self,
        scratch: &Path,
        cancel: &tokio::sync::watch::Receiver<bool>,
    ) -> Result<EditRules> {
        let fixed = FixedPaths::read(&self.checkout, &self.git(&["ls-files", "-s", "-z"])?)?;
        let build = TrustedBuild::read(
            &self.checkout,
            fixed,
            &self.cargo,
            &self.rustc,
            scratch,
            crate::sandbox::FetchCancellation::Watch(cancel.clone()),
        )
        .await?;
        Ok(build.rules(&self.package, &self.editable)?)
    }

    /// Checks the applied candidate before any of its code is built or run.
    fn policy_review(
        &self,
        rules: &EditRules,
        approvals: &[ApprovedTestChange],
    ) -> Result<(), (RejectionCode, Option<String>)> {
        let changes = self
            .git(&[
                "diff",
                "--raw",
                "-z",
                "--no-ext-diff",
                "--no-renames",
                "--ignore-submodules=none",
                &self.base,
                &self.tree,
                "--",
            ])
            .map_err(|_| (RejectionCode::ManifestPolicy, None))?;
        rules
            .check(&changes)
            .map_err(|error| (RejectionCode::ManifestPolicy, Some(error)))?;
        test_integrity::check(&changes, approvals, &self.package, rules.test_targets(), |base, path| {
            let revision = if base { &self.base } else { &self.tree };
            let object = format!("{revision}:{path}");
            let length = self.git(&["cat-file", "-s", &object]).ok()
                .and_then(|length| length.parse::<usize>().ok())
                .ok_or(test_integrity::IntegrityError::Input("test source unavailable"))?;
            if length > test_integrity::MAX_SOURCE {
                return Err(test_integrity::IntegrityError::Input("Rust source exceeds test integrity limit"));
            }
            self.git(&["cat-file", "blob", &object])
                .map_err(|_| test_integrity::IntegrityError::Input("test source unavailable"))
        }).map_err(|error| (RejectionCode::ManifestPolicy, Some(error.to_string())))?;
        self.repository_policy().map_err(|code| (code, None))
    }

    fn repository_policy(&self) -> Result<(), RejectionCode> {
        let names = self
            .git(&[
                "ls-tree",
                "--name-only",
                &self.base,
                "--",
                TRUSTED_POLICY_FILE,
            ])
            .map_err(|_| RejectionCode::PolicyComparisonFailed)?;
        if names.is_empty() {
            return Ok(());
        }
        if names != TRUSTED_POLICY_FILE {
            return Err(RejectionCode::InvalidManifest);
        }
        let spec = format!("{}:{TRUSTED_POLICY_FILE}", self.base);
        let contents = self
            .git(&["show", &spec])
            .map_err(|_| RejectionCode::PolicyComparisonFailed)?;
        validate_manifest(&contents, &self.package, &self.require_tests)
    }

    fn clone_private(&self, destination: &Path) -> Result<()> {
        let source = self.checkout.canonicalize()?;
        let parent = destination
            .parent()
            .ok_or("private checkout has no parent")?;
        let target = destination
            .file_name()
            .ok_or("private checkout has no name")?;
        #[expect(
            clippy::disallowed_methods,
            reason = "the verifier runs pinned Git and Cargo binaries itself"
        )]
        let output = Command::new("/usr/bin/setpriv")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .current_dir(parent)
            .args([
                "--pdeathsig",
                "TERM",
                "--",
                "/usr/bin/git",
                "clone",
                "--no-local",
                "--no-hardlinks",
                "--no-checkout",
                "--",
            ])
            .arg(source)
            .arg(target)
            .output()?;
        if !output.status.success() {
            return Err("could not create private verification checkout".into());
        }
        Ok(())
    }
}

fn parse_cli(mut args: impl Iterator<Item = OsString>) -> Result<Cli> {
    let first = args.next();
    let mut normalized = vec![OsString::from("dev verify")];
    match first.as_deref() {
        Some(value)
            if value == "keygen"
                || value == "verify"
                || value == "serve"
                || value == "enroll-worker"
                || value == "revoke-worker"
                || value == "trust-caller" =>
        {
            normalized.push(first.ok_or("missing verifier operation")?);
        }
        Some(value)
            if value == "--help" || value == "-h" || value == "--version" || value == "-V" =>
        {
            normalized.push(value.to_os_string());
        }
        Some(value) => {
            normalized.push("verify".into());
            normalized.push(value.to_os_string());
        }
        None => normalized.push("verify".into()),
    }
    normalized.extend(args);
    Ok(Cli::parse_from(normalized))
}

fn read_public_key(path: &Path) -> Result<Vec<u8>> {
    if !path.is_absolute() {
        return Err("public key path must be absolute".into());
    }
    let mut public_key = Vec::with_capacity(33);
    fs::File::open(path)
        .and_then(|file| file.take(33).read_to_end(&mut public_key))
        .map_err(|error| {
            format!(
                "could not read public key {}: {error}",
                path.display()
            )
        })?;
    if public_key.len() != 32 {
        return Err("public key must contain exactly 32 raw bytes".into());
    }
    Ok(public_key)
}

fn trust_caller(trust: TrustCaller) -> Result<()> {
    if !trust.store.is_absolute() {
        return Err("artifact store path must be absolute".into());
    }
    let public_key = read_public_key(&trust.public_key)?;
    ArtifactStore::initialize_with_trusted_caller_authority(&trust.store, &public_key)?;
    Ok(())
}

fn generate_key(keygen: Keygen) -> Result<()> {
    if !keygen.private_key.is_absolute()
        || !keygen.public_key.is_absolute()
        || keygen.private_key == keygen.public_key
    {
        return Err("key paths must be distinct absolute paths".into());
    }
    let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
        .map_err(|error| io::Error::other(format!("could not generate verifier key: {error}")))?;
    let pair = Ed25519KeyPair::from_pkcs8(document.as_ref()).map_err(|error| {
        io::Error::other(format!("could not parse generated verifier key: {error}"))
    })?;
    let mut private = OpenOptions::new();
    private.write(true).create_new(true).mode(0o600);
    let mut file = private.open(&keygen.private_key)?;
    if let Err(error) = file
        .write_all(document.as_ref())
        .and_then(|_| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(&keygen.private_key);
        return Err(error.into());
    }
    drop(file);
    let public_result = (|| -> Result<()> {
        let mut public = OpenOptions::new();
        public.write(true).create_new(true).mode(0o644);
        let mut file = public.open(&keygen.public_key).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("could not create public key: {error}"),
            )
        })?;
        if let Err(error) = file
            .write_all(pair.public_key().as_ref())
            .and_then(|_| file.sync_all())
        {
            drop(file);
            let _ = fs::remove_file(&keygen.public_key);
            return Err(error.into());
        }
        Ok(())
    })();
    if let Err(error) = public_result {
        let _ = fs::remove_file(&keygen.private_key);
        return Err(error);
    }
    Ok(())
}

/// A rejection whose code survives the trip through `Box<dyn Error>`.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
struct Rejected {
    code: RejectionCode,
    message: String,
    /// What the server may pass on to the agent.
    detail: Option<String>,
}

impl Rejected {
    fn code(&self) -> RejectionCode {
        self.code
    }
}

fn report_rejection(store: &Path, code: RejectionCode) -> Box<dyn Error> {
    report_detailed_rejection(store, code, None)
}

fn report_detailed_rejection(
    store: &Path,
    code: RejectionCode,
    detail: Option<String>,
) -> Box<dyn Error> {
    let rejection = VerificationRejection::new(code);
    let mut message = format!("{}: {}", rejection.code(), rejection.message());
    if let Some(detail) = &detail {
        message = format!("{message}: {detail}");
    }
    if let Err(error) = RejectionHistory::open(store).and_then(|history| history.record(rejection))
    {
        message = format!("{message}; could not persist rejection: {error}");
    }
    Rejected {
        code,
        message,
        detail,
    }
    .into()
}

fn reject<T>(store: &Path, code: RejectionCode) -> Result<T> {
    Err(report_rejection(store, code))
}

fn verified_test_count(
    store: &Path,
    command: CargoVerificationCommand,
    stdout: &str,
    required: &[String],
) -> Result<u64> {
    let passed = command
        .count_with_required(stdout, required)
        .map_err(|code| report_rejection(store, code))?;
    if matches!(command, CargoVerificationCommand::UnfilteredTest)
        && scarlett_core::verification::complete_harness_runs(stdout) != Some(passed)
    {
        return reject(store, RejectionCode::VerificationFailed);
    }
    Ok(passed)
}

fn certify_test_run(
    v: &Verification,
    source_checkout: &Path,
    temp_root: &Path,
    command: CargoVerificationCommand,
    stdout: &str,
    mut evidence: serde_json::Value,
) -> Result<serde_json::Value> {
    let passed = verified_test_count(&v.store, command, stdout, &v.require_tests)?;
    evidence["passed"] = json!(passed);
    if let Err(error) = issue_receipt(v, source_checkout, temp_root, &mut evidence) {
        let _ = report_rejection(&v.store, RejectionCode::ReceiptIssueFailed);
        return Err(error);
    }
    Ok(evidence)
}

fn validate_signing_inputs(v: &Verification) -> Result<()> {
    let fields = [
        v.signing_key.is_some(),
        v.receipt_dir.is_some(),
        v.task_id.is_some(),
        v.generation.is_some(),
        v.worker_id.is_some(),
        v.author_id.is_some(),
        v.repository.is_some(),
        v.branch.is_some(),
    ];
    if fields.iter().any(|present| *present) && fields.iter().any(|present| !present) {
        return Err("receipt signing requires key, destination, task, generation, worker, author, repository, and branch".into());
    }
    if v.generation == Some(0) {
        return Err("receipt generation must be positive".into());
    }
    for value in [
        v.task_id.as_deref(),
        v.worker_id.as_deref(),
        v.author_id.as_deref(),
        v.repository.as_deref(),
        v.branch.as_deref(),
    ] {
        if value.is_some_and(|text| text.trim().is_empty()) {
            return Err("receipt identity fields must not be blank".into());
        }
    }
    Ok(())
}

fn load_signing_key(path: &Path) -> Result<Ed25519KeyPair> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return Err("signing key must be a private regular file with mode 0600 or stricter".into());
    }
    let mut key_bytes = fs::read(path)?;
    let pair = Ed25519KeyPair::from_pkcs8(&key_bytes).map_err(|error| {
        io::Error::other(format!("could not parse verifier signing key: {error}"))
    });
    key_bytes.fill(0);
    Ok(pair?)
}

fn issue_receipt(
    v: &Verification,
    source_checkout: &Path,
    temp_root: &Path,
    evidence: &mut serde_json::Value,
) -> Result<()> {
    let Some(key_path) = v.signing_key.as_ref() else {
        return Ok(());
    };
    let receipt_dir = v
        .receipt_dir
        .as_ref()
        .ok_or("missing receipt destination")?;
    let receipt_root = receipt_dir.canonicalize()?;
    let temp_root = temp_root.canonicalize()?;
    let pair = load_signing_key(key_path)?;
    let key_path = key_path.canonicalize()?;
    let checkout = v.checkout.canonicalize()?;
    let store = v.store.canonicalize()?;
    let cache = v.cache.canonicalize()?;
    if [
        &checkout,
        source_checkout,
        &temp_root,
        &store,
        &cache,
        &receipt_root,
    ]
    .iter()
    .any(|root| key_path.starts_with(root) || root.starts_with(&key_path))
    {
        return Err(
            "signing key must be outside checkout, artifact store, cache, and receipts".into(),
        );
    }
    let reviewer_id = format!(
        "ed25519:{}",
        blake3::hash(pair.public_key().as_ref()).to_hex()
    );
    evidence["task_id"] =
        serde_json::Value::String(v.task_id.clone().ok_or("missing task identity")?);
    evidence["generation"] = serde_json::Value::from(v.generation.ok_or("missing generation")?);
    let author_id = v.author_id.clone().ok_or("missing author identity")?;
    let worker_id = v.worker_id.clone().ok_or("missing worker identity")?;
    if author_id != worker_id {
        return Err("receipt author identity must match the verified worker lease".into());
    }
    evidence["worker_id"] = serde_json::Value::String(worker_id);
    evidence["author_id"] = serde_json::Value::String(author_id);
    if evidence["author_id"].as_str() == Some(&reviewer_id) {
        return Err("verifier reviewer identity must differ from candidate author".into());
    }
    evidence["reviewer_id"] = serde_json::Value::String(reviewer_id);
    evidence["repository"] =
        serde_json::Value::String(v.repository.clone().ok_or("missing repository")?);
    evidence["branch"] = serde_json::Value::String(v.branch.clone().ok_or("missing branch")?);
    evidence["approved"] = serde_json::Value::Bool(true);
    let expires = chrono::Utc::now()
        .timestamp()
        .checked_add(600)
        .ok_or("receipt expiry overflow")?;
    evidence["expires"] = serde_json::Value::from(expires);
    let bytes = serde_json::to_vec(evidence)?;
    let signature = pair.sign(&bytes);
    let tree = evidence["tree"].as_str().ok_or("missing verified tree")?;
    let receipt_path = receipt_root.join(format!("{tree}.json"));
    let signature_path = receipt_root.join(format!("{tree}.sig"));
    let mut receipt = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&receipt_path)?;
    if let Err(error) = receipt.write_all(&bytes).and_then(|_| receipt.sync_all()) {
        let _ = fs::remove_file(&receipt_path);
        return Err(error.into());
    }
    let mut signature_file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&signature_path)
    {
        Ok(file) => file,
        Err(error) => {
            let _ = fs::remove_file(&receipt_path);
            return Err(error.into());
        }
    };
    if let Err(error) = signature_file
        .write_all(signature.as_ref())
        .and_then(|_| signature_file.sync_all())
    {
        let _ = fs::remove_file(&signature_path);
        let _ = fs::remove_file(&receipt_path);
        return Err(error.into());
    }
    Ok(())
}

const CALLER_BINDING_MAGIC: &[u8] = b"SCARLETT-CALLER-SCOPE-V1:";
const MAX_SCOPE_COMPONENT_BYTES: usize = 256;

fn read_caller_binding(reader: &mut impl Read) -> Result<Vec<u8>> {
    let mut magic = vec![0; CALLER_BINDING_MAGIC.len()];
    reader.read_exact(&mut magic)?;
    if magic != CALLER_BINDING_MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing supervisor caller binding",
        )
        .into());
    }
    let mut binding =
        Vec::with_capacity(CALLER_BINDING_MAGIC.len() + 4 + 2 * MAX_SCOPE_COMPONENT_BYTES + 64);
    binding.extend_from_slice(&magic);
    let mut lengths = [0; 4];
    reader.read_exact(&mut lengths)?;
    let tenant_len = usize::from(u16::from_be_bytes([lengths[0], lengths[1]]));
    let resource_len = usize::from(u16::from_be_bytes([lengths[2], lengths[3]]));
    if tenant_len == 0
        || resource_len == 0
        || tenant_len > MAX_SCOPE_COMPONENT_BYTES
        || resource_len > MAX_SCOPE_COMPONENT_BYTES
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid supervisor caller scope lengths",
        )
        .into());
    }
    binding.extend_from_slice(&lengths);
    let remaining = tenant_len + resource_len + 64;
    let binding_offset = binding.len();
    binding.resize(binding_offset + remaining, 0);
    reader.read_exact(&mut binding[binding_offset..])?;
    Ok(binding)
}

/// Runs the subcommand with the arguments that follow its name.
pub async fn run(arguments: impl Iterator<Item = OsString>) -> Result<()> {
    let v = match parse_cli(arguments)?.command {
        Operation::Verify(verification) => verification,
        Operation::Keygen(keygen) => return generate_key(keygen),
        Operation::Serve(options) => return serve::run(options).await,
        Operation::TrustCaller(trust) => return trust_caller(trust),
        Operation::EnrollWorker(args) => return args.identity.update(Some(&args.public_key)).await,
        Operation::RevokeWorker(identity) => return identity.update(None).await,
    };
    let public_key_path = std::env::var_os("SCARLETT_ARTIFACT_CALLER_PUBLIC_KEY")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or("trusted artifact caller public key is unavailable")?;
    let public_key = read_public_key(&public_key_path)?;
    let store = ArtifactStore::open_with_trusted_caller_authority(&v.store, &public_key)
        .map_err(|error| -> Box<dyn Error> {
            if error.kind() == io::ErrorKind::NotFound {
                format!(
                    "artifact store {} has no trusted caller key; run dev verify trust-caller --store <absolute store path> --public-key <absolute caller public key path>",
                    v.store.display()
                )
                .into()
            } else {
                error.into()
            }
        })?;
    let binding = read_caller_binding(&mut io::stdin().lock())?;
    let access = store.authorize_signed_binding(&binding)?;
    validate_required_tests(&v.require_tests).map_err(|code| report_rejection(&v.store, code))?;
    if validate_signing_inputs(&v).is_err() {
        return reject(&v.store, RejectionCode::MissingBinding);
    }
    let mut approved = Vec::new();
    io::stdin()
        .take(MAX_ARTIFACT_BYTES as u64 + 1)
        .read_to_end(&mut approved)?;
    if approved.is_empty() || approved.len() > MAX_ARTIFACT_BYTES {
        return reject(&v.store, RejectionCode::InvalidManifest);
    }
    let artifact = blake3::hash(&approved).to_hex().to_string();
    if store.get_scoped(&artifact, &access)? != approved {
        return reject(&v.store, RejectionCode::Mismatch);
    }
    let temp = tempfile::tempdir()?;
    let (_cancel, cancel) = tokio::sync::watch::channel(false);
    let bytes = verify_patch(
        v,
        Candidate {
            patch: approved,
            access: &access,
            expected_passed: None,
            holdouts: Vec::new(),
            recorder: None,
            policy_package: None,
            cache_authority: Some(&public_key),
            approved_test_changes: Vec::new(),
            moon_ci: None,
        },
        temp.path(),
        cancel,
    )
    .await?;
    io::stdout().write_all(&bytes)?;
    Ok(())
}

/// Shows the operator why a build failed. Candidate code can write this text,
/// so it is bounded and control characters are escaped.
fn log_tail(stderr: &str) {
    let lines: Vec<_> = stderr.lines().rev().take(20).collect();
    for line in lines.iter().rev() {
        let line: String = line.chars().take(300).collect();
        eprintln!("  | {}", line.escape_debug());
    }
}

/// Exact patch bytes already read from the artifact store by digest.
struct Candidate<'a> {
    patch: Vec<u8>,
    access: &'a AuthorizedAccess,
    /// Test count the builder claims, when the receipt must match it.
    expected_passed: Option<u64>,
    holdouts: Vec<Holdout>,
    recorder: Option<observations::Recorder<'a>>,
    policy_package: Option<&'a crate::run_start::checkout::exchange::VerifiedPackage>,
    /// Pins the evidence cache. Absent when no evidence cache is kept.
    cache_authority: Option<&'a [u8]>,
    approved_test_changes: Vec<ApprovedTestChange>,
    moon_ci: Option<&'a Path>,
}

async fn run_cargo(
    v: &Verification,
    temp: &Path,
    request: JobRequest,
    cancel: &tokio::sync::watch::Receiver<bool>,
    label: Option<&str>,
) -> Result<JobOutcome> {
    let outcome = supervisor::run(
        JobSpec {
            roots: AllowedRoots {
                worktree: v.checkout.canonicalize()?,
                temp: temp.to_owned(),
            },
            toolchain: Toolchain {
                cargo: v.cargo.clone(),
                rustc: v.rustc.clone(),
            },
            request,
            directory: None,
            timeout: Duration::from_secs(900),
            output_limit_bytes: 1_048_576,
            staging_limit_bytes: DEFAULT_STAGING_LIMIT_BYTES,
            cpu_seconds: Some(300),
            resources: ResourceLimits::from_environment()?,
        },
        cancel.clone(),
    )
    .await?;
    if outcome.status == JobStatus::Cancelled {
        return Err("verification was cancelled".into());
    }
    if let Some(label) = label
        && (outcome.status != JobStatus::Succeeded || outcome.exit_code != Some(0))
    {
        eprintln!("{label} ended with {:?}", outcome.status);
        log_tail(&outcome.stderr);
    }
    Ok(outcome)
}

async fn cargo_test(
    v: &Verification,
    temp: &Path,
    cancel: &tokio::sync::watch::Receiver<bool>,
    label: Option<&str>,
) -> Result<JobOutcome> {
    run_cargo(
        v,
        temp,
        JobRequest::CargoTest {
            package: v.package.clone(),
            filter: None,
        },
        cancel,
        label,
    )
    .await
}

async fn cargo_format(
    v: &Verification,
    temp: &Path,
    cancel: &tokio::sync::watch::Receiver<bool>,
) -> Result<JobOutcome> {
    run_cargo(
        v,
        temp,
        JobRequest::CargoFmt,
        cancel,
        Some("Sandboxed formatting check"),
    )
    .await
}




