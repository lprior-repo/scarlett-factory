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
    ArtifactStore, MAX_ARTIFACT_BYTES, VerificationCache, VerificationInputs,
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

mod serve;
mod test_integrity;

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
    fn policy_review(&self, rules: &EditRules) -> Result<(), (RejectionCode, Option<String>)> {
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
        self.test_integrity(&changes)?;
        self.repository_policy().map_err(|code| (code, None))
    }

    fn test_integrity(&self, changes: &str) -> Result<(), (RejectionCode, Option<String>)> {
        test_integrity::check(changes, |revision, path| {
            let revision = if revision == "base" { &self.base } else { &self.tree };
            self.git(&["show", &format!("{revision}:{path}")]).map_err(|_| "test source unavailable".to_owned())
        }).map_err(|error| (RejectionCode::ManifestPolicy, Some(error)))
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
            cache_authority: Some(&public_key),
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
    /// Pins the evidence cache. Absent when no evidence cache is kept.
    cache_authority: Option<&'a [u8]>,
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

/// Runs the hidden tests after the visible ones passed. One build covers all of
/// them; only a failure costs a build per clause, to name the first unmet one.
async fn check_holdouts(
    v: &Verification,
    package: &Path,
    holdouts: &[Holdout],
    visible: u64,
    temp: &Path,
    cancel: &tokio::sync::watch::Receiver<bool>,
) -> Result<()> {
    for holdout in holdouts {
        if !holdouts_pass(v, package, std::slice::from_ref(holdout), visible, temp, cancel).await? {
            return Err(report_detailed_rejection(
                &v.store,
                RejectionCode::HoldoutFailed,
                Some(holdout.clause.clone()),
            ));
        }
    }
    if holdouts.len() > 1 && !holdouts_pass(v, package, holdouts, visible, temp, cancel).await? {
        return reject(&v.store, RejectionCode::VerificationFailed);
    }
    Ok(())
}

async fn holdouts_pass(
    v: &Verification,
    package: &Path,
    holdouts: &[Holdout],
    visible: u64,
    temp: &Path,
    cancel: &tokio::sync::watch::Receiver<bool>,
) -> Result<bool> {
    let tests = package.join("tests");
    fs::create_dir_all(&tests)?;
    let mut files = Vec::with_capacity(holdouts.len());
    for (index, holdout) in holdouts.iter().enumerate() {
        let digest = blake3::hash(&holdout.source).to_hex().to_string();
        let path = tests.join(format!("contract_{}_{}.rs", digest, index));
        let mut file = fs::File::create_new(&path)?;
        file.write_all(&holdout.source)?;
        let mut permissions = file.metadata()?.permissions();
        permissions.set_readonly(true);
        file.set_permissions(permissions)?;
        files.push((path, digest));
    }
    let outcome = cargo_test(v, temp, cancel, None).await?;
    for (file, digest) in files {
        let content = fs::read(&file)?;
        if blake3::hash(&content).to_hex().as_str() != digest {
            return reject(&v.store, RejectionCode::VerificationFailed);
        }
        fs::remove_file(file)?;
    }
    v.check(&v.tree)?;
    if outcome.status != JobStatus::Succeeded || outcome.exit_code != Some(0) {
        return Ok(false);
    }
    let Some(passed) = scarlett_core::verification::complete_harness_runs(&outcome.stdout) else {
        return Ok(false);
    };
    if passed < visible.saturating_add(u64::try_from(holdouts.len())?) {
        eprintln!(
            "The hidden tests did not run. Each file needs a test, and the package must not set autotests = false"
        );
        return reject(&v.store, RejectionCode::VerificationFailed);
    }
    Ok(true)
}

/// Rebuilds the candidate from the pinned inputs, runs the tests in the
/// sandbox, and issues the receipt when signing was requested.
async fn verify_patch(
    mut v: Verification,
    candidate: Candidate<'_>,
    temp: &Path,
    cancel: tokio::sync::watch::Receiver<bool>,
) -> Result<Vec<u8>> {
    let approved = candidate.patch;
    let artifact = blake3::hash(&approved).to_hex().to_string();
    let source_checkout = v.checkout.canonicalize()?;
    v.check(&v.git(&["rev-parse", "HEAD^{tree}"])?)?;
    let private_checkout = temp.join("checkout");
    v.clone_private(&private_checkout)?;
    v.checkout = private_checkout;
    let base = v.base.clone();
    v.git(&["checkout", "--detach", &base])?;
    v.check(&v.git(&["rev-parse", "HEAD^{tree}"])?)?;
    let rules = match v.edit_rules(temp, &cancel).await {
        Ok(rules) => rules,
        Err(_) if *cancel.borrow() => return Err("verification was cancelled".into()),
        Err(error) => {
            eprintln!("Could not work out what the candidate may change: {error}");
            return Err(report_detailed_rejection(
                &v.store,
                RejectionCode::ManifestPolicy,
                Some("the packages of the trusted base could not be read, so nothing can be approved; the operator finds the reason in the verifier log".into()),
            ));
        }
    };
    let patch = temp.join("change.patch");
    let mut file = std::fs::File::create_new(&patch)?;
    file.write_all(&approved)?;
    if !approved.ends_with(b"\n") {
        file.write_all(b"\n")?;
    }
    drop(file);
    v.git(&[
        "apply",
        "--index",
        "--whitespace=error",
        "--",
        patch.to_str().ok_or("non-UTF8 path")?,
    ])?;
    if v.git(&["write-tree"])? != v.tree {
        return reject(&v.store, RejectionCode::Tree);
    }
    v.check(&v.tree)?;
    v.policy_review(&rules)
        .map_err(|(code, detail)| report_detailed_rejection(&v.store, code, detail))?;
    #[expect(
        clippy::disallowed_methods,
        reason = "the verifier runs pinned Git and Cargo binaries itself"
    )]
    let version = Command::new(&v.rustc).arg("-Vv").output()?;
    if !version.status.success() {
        return Err("could not identify compiler".into());
    }
    let toolchain = String::from_utf8(version.stdout)?;
    let toolchain = toolchain.trim();
    #[expect(
        clippy::disallowed_methods,
        reason = "the verifier runs pinned Git and Cargo binaries itself"
    )]
    let cargo_version = Command::new(&v.cargo).arg("-V").output()?;
    if !cargo_version.status.success() {
        return Err("could not identify Cargo version".into());
    }
    let cargo_version = String::from_utf8(cargo_version.stdout)?;
    let cargo_version = cargo_version.trim();
    let required_tests_json = serde_json::Value::Array(
        v.require_tests
            .iter()
            .map(|name| serde_json::Value::String(name.clone()))
            .collect(),
    );
    let mut inputs = vec![
        ("package".into(), v.package.clone()),
        ("artifact".into(), artifact.clone()),
        ("base".into(), v.base.clone()),
        ("cargo".into(), cargo_version.to_owned()),
    ];
    if !v.require_tests.is_empty() {
        inputs.push((
            "required_tests".into(),
            v.require_tests
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(","),
        ));
    }
    let inputs = VerificationInputs::new(&v.tree, toolchain, "scarlett-cargo-v1", inputs)?;
    let formatting = cargo_format(&v, temp, &cancel).await?;
    if formatting.status != JobStatus::Succeeded || formatting.exit_code != Some(0) {
        return reject(&v.store, RejectionCode::FormattingFailed);
    }
    let checked = run_cargo(
        &v,
        temp,
        JobRequest::CargoCheck { package: v.package.clone() },
        &cancel,
        Some("Sandboxed compilation check"),
    ).await?;
    if checked.status != JobStatus::Succeeded || checked.exit_code != Some(0) {
        return Err(report_detailed_rejection(
            &v.store,
            RejectionCode::VerificationFailed,
            Some("compilation check failed".into()),
        ));
    }
    // The evidence cache is written only after today's independent run passes;
    // it never skips verification or decides whether verified output is emitted.
    let outcome = cargo_test(&v, temp, &cancel, Some("Sandboxed tests")).await?;
    if outcome.status != JobStatus::Succeeded || outcome.exit_code != Some(0) {
        return reject(&v.store, RejectionCode::VerificationFailed);
    }
    let passed = verified_test_count(
        &v.store,
        CargoVerificationCommand::UnfilteredTest,
        &outcome.stdout,
        &v.require_tests,
    )?;
    if candidate
        .expected_passed
        .is_some_and(|expected| expected != passed)
    {
        return reject(&v.store, RejectionCode::Mismatch);
    }
    v.check(&v.tree)?;
    check_holdouts(
        &v,
        &v.checkout.join(rules.package_directory()),
        &candidate.holdouts,
        passed,
        temp,
        &cancel,
    )
    .await?;
    let mut evidence = json!({"tree":v.tree, "base":v.base, "toolchain":toolchain, "policy":"scarlett-cargo-v1",
        "artifact_id":artifact, "package":v.package, "failed":0, "ignored":0, "formatted":true,
        "clause_evidence": candidate.holdouts.iter().map(|holdout| {
            (&holdout.clause, scarlett_types::EvidenceLevel::Tested)
        }).collect::<std::collections::BTreeMap<_, _>>()});
    if !v.require_tests.is_empty() {
        evidence["required_tests"] = required_tests_json;
    }
    fs::create_dir_all(&v.cache)?;
    let evidence = certify_test_run(
        &v,
        &source_checkout,
        temp,
        CargoVerificationCommand::UnfilteredTest,
        &outcome.stdout,
        evidence,
    )?;
    let bytes = serde_json::to_vec(&evidence)?;
    if let Some(public_key) = candidate.cache_authority
        && let Err(error) = VerificationCache::open_with_trusted_caller_authority(
            &v.cache, public_key,
        )
        .and_then(|cache| {
            cache
                .record_after_verification(&inputs, &bytes, candidate.access)
                .map(|_| ())
        })
    {
        eprintln!("could not update verification evidence cache: {error}");
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::{
        Keygen, Result, TrustedPolicy, Verification, generate_key, issue_receipt, report_rejection,
        validate_manifest, validate_required_tests, validate_signing_inputs,
    };
    use crate::artifacts::rejection::{RejectionCode, RejectionHistory, check_required_tests};
    use ring::signature::{ED25519, KeyPair, UnparsedPublicKey};
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    fn green_stdout() -> String {
        "running 1 test\n\
         test adds_pair ... ok\n\
         \n\
         test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s\n"
            .to_owned()
    }

    #[test]
    fn required_passing_test_is_accepted() {
        assert_eq!(
            check_required_tests(&green_stdout(), &["adds_pair".to_owned()]),
            Ok(())
        );
    }

    #[test]
    fn missing_required_test_is_rejected() -> Result<()> {
        assert_eq!(
            check_required_tests(&green_stdout(), &["other_test".to_owned()]),
            Err(RejectionCode::RequiredTestMissing)
        );
        Ok(())
    }

    #[test]
    fn ignored_required_test_is_rejected() -> Result<()> {
        let stdout = green_stdout().replace("test adds_pair ... ok", "test adds_pair ... ignored");
        assert_eq!(
            check_required_tests(&stdout, &["adds_pair".to_owned()]),
            Err(RejectionCode::RequiredTestIgnored)
        );
        Ok(())
    }

    #[test]
    fn failed_required_test_is_rejected() -> Result<()> {
        let stdout = green_stdout().replace("test adds_pair ... ok", "test adds_pair ... FAILED");
        assert_eq!(
            check_required_tests(&stdout, &["adds_pair".to_owned()]),
            Err(RejectionCode::RequiredTestFailed)
        );
        Ok(())
    }

    #[test]
    fn duplicate_passing_required_test_is_rejected() -> Result<()> {
        let stdout = format!("{}{}", green_stdout(), green_stdout());
        assert_eq!(
            check_required_tests(&stdout, &["adds_pair".to_owned()]),
            Err(RejectionCode::RequiredTestDuplicate)
        );
        Ok(())
    }

    #[test]
    fn empty_required_list_is_a_no_op() -> Result<()> {
        check_required_tests(&green_stdout(), &[])
            .expect("empty required-test list accepts valid test output");
        Ok(())
    }

    #[test]
    fn duplicate_required_names_return_typed_rejection() {
        assert_eq!(
            validate_required_tests(&["a".to_owned(), "a".to_owned()]),
            Err(RejectionCode::RequiredTestDuplicate)
        );
    }

    #[test]
    fn malformed_required_names_return_typed_rejection() {
        assert_eq!(
            validate_required_tests(&[String::new()]),
            Err(RejectionCode::InvalidManifest)
        );
        assert_eq!(
            validate_required_tests(&["has,comma".to_owned()]),
            Err(RejectionCode::InvalidManifest)
        );
        let many: Vec<String> = (0..33).map(|i| format!("test_{i}")).collect();
        assert_eq!(
            validate_required_tests(&many),
            Err(RejectionCode::InvalidManifest)
        );
    }

    #[test]
    fn malformed_policy_is_typed_and_durable_without_input_leakage() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store = directory.path().join("store");
        let contents = r#"{"policy":"scarlett-cargo-v1","package":"fixture","required_tests":["secret-test"]} trailing"#;
        let error = validate_manifest(contents, "fixture", &["secret-test".to_owned()])
            .expect_err("malformed manifest must be rejected");
        assert_eq!(error, RejectionCode::InvalidManifest);
        let history = RejectionHistory::open(&store)?;
        let returned_error = report_rejection(&store, error);
        assert!(returned_error.to_string().contains(error.as_str()));
        let records = history.records()?;
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].code(), error.as_str());
        assert_eq!(records[0].category().as_str(), "verification");
        assert!(!records[0].message().contains("secret-test"));
        Ok(())
    }

    #[test]
    fn required_policy_survives_reordering_and_rejects_missing_or_duplicate_checks() {
        let contents = r#"{"policy":"scarlett-cargo-v1","package":"fixture","required_tests":["first","second"]}"#;
        assert!(validate_manifest(contents, "fixture", &["second".into(), "first".into()]).is_ok());
        assert_eq!(
            validate_manifest(contents, "fixture", &["second".into()]),
            Err(RejectionCode::RequiredTestMissing)
        );
        assert_eq!(
            validate_manifest(contents, "fixture", &["first".into(), "first".into(), "second".into()]),
            Err(RejectionCode::RequiredTestDuplicate)
        );
    }

    #[test]
    fn policy_mismatch_is_typed() {
        let contents = serde_json::to_string(&TrustedPolicy {
            policy: "wrong-policy".into(),
            package: "fixture".into(),
            required_tests: vec!["adds_pair".into()],
        })
        .expect("fixture policy serializes");
        assert_eq!(
            validate_manifest(&contents, "fixture", &["adds_pair".into()]),
            Err(RejectionCode::ManifestPolicy)
        );
    }

    #[test]
    fn unsatisfied_manifest_persists_each_reason_and_issues_no_receipt() -> Result<()> {
        use super::{CargoVerificationCommand::*, certify_test_run};
        let green = green_stdout();
        let filtered = green.replace("0 filtered out", "1 filtered out");
        let empty = green.replace("1 passed", "0 passed");
        let ignored = green
            .replace("adds_pair ... ok", "adds_pair ... ignored, fixture")
            .replace("0 ignored", "1 ignored");
        for (command, stdout, required, code) in [
            (FilteredTest, green.as_str(), "adds_pair", "tests_filtered"),
            (UnfilteredTest, &filtered, "adds_pair", "tests_filtered"),
            (UnfilteredTest, &empty, "adds_pair", "tests_empty"),
            (
                UnfilteredTest,
                &ignored,
                "adds_pair",
                "required_test_ignored",
            ),
            (UnfilteredTest, &green, "not_run", "required_test_missing"),
            (Check, &green, "adds_pair", "compile_only"),
        ] {
            let directory = tempfile::tempdir()?;
            let mut v = signing_fixture(directory.path())?;
            v.require_tests = vec![required.into()];
            let evidence = serde_json::json!({"tree":v.tree});
            let error = certify_test_run(&v, &v.checkout, &v.checkout, command, stdout, evidence)
                .expect_err("unsatisfied evidence must block signing");
            assert!(error.to_string().starts_with(&format!("{code}:")));
            let records = RejectionHistory::open(&v.store)?.records()?;
            assert_eq!(
                records
                    .iter()
                    .map(|record| record.code())
                    .collect::<Vec<_>>(),
                [code]
            );
            assert_eq!(
                fs::read_dir(v.receipt_dir.ok_or("receipt directory")?)?.count(),
                0
            );
        }
        let directory = tempfile::tempdir()?;
        let mut v = signing_fixture(directory.path())?;
        v.require_tests = vec!["adds_pair".into()];
        let evidence = serde_json::json!({"tree":v.tree});
        let accepted = certify_test_run(
            &v,
            &v.checkout,
            &v.checkout,
            UnfilteredTest,
            &green,
            evidence,
        )?;
        assert_eq!(accepted["passed"], 1);
        let receipts = v.receipt_dir.ok_or("receipt directory")?;
        assert!(receipts.join("tree.json").is_file());
        assert!(receipts.join("tree.sig").is_file());
        Ok(())
    }

    fn signing_fixture(directory: &Path) -> Result<Verification> {
        let private_key = directory.join("verifier.pk8");
        let public_key = directory.join("verifier.pub");
        generate_key(Keygen {
            private_key: private_key.clone(),
            public_key,
        })?;
        let metadata = fs::metadata(&private_key)?;
        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
        let checkout = directory.join("checkout");
        let store = directory.join("store");
        let cache = directory.join("cache");
        let receipts = directory.join("receipts");
        for path in [&checkout, &store, &cache, &receipts] {
            fs::create_dir(path)?;
        }
        Ok(Verification {
            checkout,
            base: "base".into(),
            tree: "tree".into(),
            package: "fixture".into(),
            cache,
            store,
            cargo: "/usr/bin/cargo".into(),
            rustc: "/usr/bin/rustc".into(),
            require_tests: Vec::new(),
            editable: Vec::new(),
            signing_key: Some(private_key),
            receipt_dir: Some(receipts),
            task_id: Some("task".into()),
            generation: Some(1),
            worker_id: Some("worker".into()),
            author_id: Some("worker".into()),
            repository: Some("https://example.invalid/repo".into()),
            branch: Some("scarlett/verified".into()),
        })
    }

    #[test]
    fn standalone_receipt_binds_distinct_verifier_to_author_and_signs_exact_bytes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source_checkout = directory.path().join("source");
        let temp_root = directory.path().join("temp");
        fs::create_dir(&source_checkout)?;
        fs::create_dir(&temp_root)?;
        let v = signing_fixture(directory.path())?;
        let mut evidence = serde_json::json!({
            "tree":"tree", "base":"base", "artifact_id":"artifact",
            "policy":"scarlett-cargo-v1", "passed":1, "failed":0, "ignored":0,
            "formatted":true
        });
        issue_receipt(&v, &source_checkout, &temp_root, &mut evidence)?;
        let bytes = fs::read(
            v.receipt_dir
                .as_ref()
                .expect("receipt directory")
                .join("tree.json"),
        )?;
        let signature = fs::read(
            v.receipt_dir
                .as_ref()
                .expect("receipt directory")
                .join("tree.sig"),
        )?;
        let key = fs::read(directory.path().join("verifier.pub"))?;
        UnparsedPublicKey::new(&ED25519, key)
            .verify(&bytes, &signature)
            .map_err(|_| "receipt signature did not verify")?;
        let receipt: serde_json::Value = serde_json::from_slice(&bytes)?;
        assert_eq!(receipt, evidence);
        assert_eq!(receipt["worker_id"], "worker");
        assert_eq!(receipt["author_id"], "worker");
        assert_ne!(receipt["reviewer_id"], receipt["author_id"]);
        assert_eq!(receipt["task_id"], "task");
        assert_eq!(receipt["generation"], 1);
        Ok(())
    }

    #[test]
    fn keygen_failure_preserves_existing_public_key_and_removes_partial_private_key() -> Result<()>
    {
        let directory = tempfile::tempdir()?;
        let private_key = directory.path().join("verifier.pk8");
        let public_key = directory.path().join("verifier.pub");
        fs::write(&public_key, b"operator-owned public key")?;
        let error = generate_key(Keygen {
            private_key: private_key.clone(),
            public_key: public_key.clone(),
        })
        .expect_err("keygen must not overwrite an existing public key");
        let io_error = error
            .downcast_ref::<std::io::Error>()
            .expect("public key creation failure retains its IO error");
        assert_eq!(io_error.kind(), std::io::ErrorKind::AlreadyExists);
        assert!(!private_key.exists());
        assert_eq!(fs::read(public_key)?, b"operator-owned public key");
        Ok(())
    }

    #[test]
    fn signing_binding_requires_complete_nonblank_positive_identity() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut v = signing_fixture(directory.path())?;
        assert!(validate_signing_inputs(&v).is_ok());
        v.generation = Some(0);
        assert!(validate_signing_inputs(&v).is_err());
        v.generation = Some(1);
        v.author_id = Some(" ".into());
        assert!(validate_signing_inputs(&v).is_err());
        v.author_id = Some("worker".into());
        v.branch = None;
        assert!(validate_signing_inputs(&v).is_err());
        Ok(())
    }

    #[test]
    fn receipt_signing_refuses_permissive_key_permissions() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source_checkout = directory.path().join("source");
        let temp_root = directory.path().join("temp");
        fs::create_dir(&source_checkout)?;
        fs::create_dir(&temp_root)?;
        let v = signing_fixture(directory.path())?;
        fs::set_permissions(
            v.signing_key.as_ref().expect("signing key"),
            fs::Permissions::from_mode(0o644),
        )?;
        let mut evidence = serde_json::json!({"tree":"tree"});
        assert!(issue_receipt(&v, &source_checkout, &temp_root, &mut evidence).is_err());
        assert!(
            !v.receipt_dir
                .as_ref()
                .expect("receipt directory")
                .join("tree.json")
                .exists()
        );
        Ok(())
    }

    #[test]
    fn receipt_rejects_reviewer_identity_equal_to_author() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source_checkout = directory.path().join("source");
        let temp_root = directory.path().join("temp");
        fs::create_dir(&source_checkout)?;
        fs::create_dir(&temp_root)?;
        let mut v = signing_fixture(directory.path())?;
        let mut key_bytes = fs::read(v.signing_key.as_ref().expect("signing key"))?;
        let pair = ring::signature::Ed25519KeyPair::from_pkcs8(&key_bytes).map_err(|error| {
            std::io::Error::other(format!("could not parse verifier signing key: {error}"))
        });
        key_bytes.fill(0);
        let pair = pair?;
        let reviewer_id = format!(
            "ed25519:{}",
            blake3::hash(pair.public_key().as_ref()).to_hex()
        );
        v.worker_id = Some(reviewer_id.clone());
        v.author_id = Some(reviewer_id);
        let mut evidence = serde_json::json!({"tree":"tree"});
        assert!(issue_receipt(&v, &source_checkout, &temp_root, &mut evidence).is_err());
        assert!(
            !v.receipt_dir
                .as_ref()
                .expect("receipt directory")
                .join("tree.json")
                .exists()
        );
        Ok(())
    }

    #[test]
    fn receipt_rejects_author_that_differs_from_worker() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let source_checkout = directory.path().join("source");
        let temp_root = directory.path().join("temp");
        fs::create_dir(&source_checkout)?;
        fs::create_dir(&temp_root)?;
        let mut v = signing_fixture(directory.path())?;
        v.author_id = Some("different-author".into());
        let mut evidence = serde_json::json!({"tree":"tree"});
        assert!(issue_receipt(&v, &source_checkout, &temp_root, &mut evidence).is_err());
        assert!(
            !v.receipt_dir
                .as_ref()
                .expect("receipt directory")
                .join("tree.json")
                .exists()
        );
        Ok(())
    }

    #[test]
    fn valid_policy_requires_each_trusted_test() {
        let contents = serde_json::to_string(&TrustedPolicy {
            policy: "scarlett-cargo-v1".into(),
            package: "fixture".into(),
            required_tests: vec!["adds_pair".into(), "preserves_sign".into()],
        })
        .expect("fixture policy serializes");
        assert_eq!(
            validate_manifest(&contents, "fixture", &["adds_pair".into()]),
            Err(RejectionCode::RequiredTestMissing)
        );
        assert_eq!(
            validate_manifest(
                &contents,
                "fixture",
                &["adds_pair".into(), "preserves_sign".into()]
            ),
            Ok(())
        );
    }

    #[test]
    fn required_test_rejections_have_distinct_codes() {
        let passing = green_stdout();
        assert_eq!(
            check_required_tests(&passing, &["missing".into()]),
            Err(RejectionCode::RequiredTestMissing)
        );
        assert_eq!(
            check_required_tests(
                &passing.replace("test adds_pair ... ok", "test adds_pair ... ignored"),
                &["adds_pair".into()]
            ),
            Err(RejectionCode::RequiredTestIgnored)
        );
        assert_eq!(
            check_required_tests(
                &passing.replace("test adds_pair ... ok", "test adds_pair ... FAILED"),
                &["adds_pair".into()]
            ),
            Err(RejectionCode::RequiredTestFailed)
        );
        assert_eq!(
            check_required_tests(&format!("{passing}{passing}"), &["adds_pair".into()]),
            Err(RejectionCode::RequiredTestDuplicate)
        );
    }

    #[test]
    fn malformed_required_names_are_rejected() {
        assert_eq!(
            validate_required_tests(&["has\nnewline".to_owned()]),
            Err(RejectionCode::InvalidManifest)
        );
        let ok: Vec<String> = (0..32).map(|i| format!("test_{i}")).collect();
        assert!(validate_required_tests(&ok).is_ok());
    }
}
