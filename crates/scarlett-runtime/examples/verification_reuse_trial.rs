//! M7 trial of the real `VerificationCache` against fresh reads of the exact
//! immutable inputs represented by its key.
//!
//! The trial stores fixture inputs in `ArtifactStore`, runs a full integrity-
//! checked read of each input to produce deterministic evidence, records that
//! evidence through `VerificationCache::record_after_verification`, and times
//! cold recording, warm `get`, a changed-candidate miss, and equivalent fresh
//! full reads. The original and changed candidate have the same byte length;
//! one content change produces a different content address and tree identity.
//!
//! Cold means an empty cache namespace, not cold storage: the OS page cache is
//! neither flushed nor controlled. Cache opening and setup are outside the
//! timed interval; cold-record timing includes the actual record API work.
//! Fresh full-read verification reopens and integrity-checks all input objects
//! through `ArtifactStore::get_scoped`; cached reuse checks the exact input key and
//! reads the evidence object. The trial exercises artifact I/O only: it does
//! not run Cargo tests or another independent verifier, grant publication
//! authority, or measure compilation speed. It makes no general performance
//! claim from one host/run.
//!
//! Run: `cargo run --release -p scarlett-runtime --example verification_reuse_trial`
//! Use `--help` for iteration, warmup, candidate-size, and seed options.

use clap::Parser;
use ring::signature::KeyPair;
use scarlett_runtime::artifacts::{
    ArtifactStore, CachedEvidence, VerificationCache, VerificationInputs,
    access::{ArtifactAccessScope, AuthorizedAccess, encode_signed_binding, signed_scope_payload},
};
use serde_json::{Value, json};
use std::error::Error;
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

const DEFAULT_ITERATIONS: usize = 64;
const DEFAULT_WARMUP: usize = 4;
const DEFAULT_CANDIDATE_BYTES: usize = 1024 * 1024;
const MAX_ITERATIONS: usize = 4096;
const MAX_WARMUP: usize = 1024;
const MAX_CANDIDATE_BYTES: usize = 16 * 1024 * 1024;
const MAX_FRESH_READ_BYTES: u64 = 512 * 1024 * 1024;
const BASE_BYTES: usize = 64 * 1024;
const DEFAULT_SEED: u64 = 0x4D37_5645_5249_4659;
const REQUIRED_TESTS: &str = "artifact_inputs_are_integrity_checked";
const POLICY_BYTES: &[u8] = b"scarlett-verification-reuse-trial-policy-v1\nread-all-keyed-inputs\ncheck-content-addressed-integrity\n";
const TEST_MANIFEST: &[u8] =
    b"suite=verification-reuse-trial-v1\nrequired=artifact_inputs_are_integrity_checked\n";
const PACKAGE_MANIFEST: &[u8] = include_bytes!("../Cargo.toml");
const WORKSPACE_LOCKFILE: &[u8] = include_bytes!("../../../Cargo.lock");
const VERIFIER_SOURCE: &[u8] = include_bytes!("../src/cli/verify.rs");
const CACHE_SOURCE: &[u8] = include_bytes!("../src/artifacts/verification.rs");

type TrialResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

#[derive(Parser)]
#[command(
    name = "verification_reuse_trial",
    about = "Benchmark immutable verification evidence reuse"
)]
struct Args {
    /// Timed samples per operation.
    #[arg(long, default_value_t = DEFAULT_ITERATIONS)]
    iterations: usize,
    /// Untimed samples per operation and candidate.
    #[arg(long, default_value_t = DEFAULT_WARMUP)]
    warmup: usize,
    /// Deterministic candidate artifact size in bytes.
    #[arg(long, default_value_t = DEFAULT_CANDIDATE_BYTES)]
    candidate_bytes: usize,
    /// Stable seed for the deterministic fixture payloads.
    #[arg(long, default_value_t = DEFAULT_SEED)]
    seed: u64,
}

#[derive(Clone)]
struct InputArtifact {
    name: &'static str,
    digest: String,
    byte_len: u64,
}

struct SharedInputs {
    base: InputArtifact,
    lockfile: InputArtifact,
    compiler: InputArtifact,
    cargo: InputArtifact,
    policy: InputArtifact,
    test_manifest: InputArtifact,
    package_manifest: InputArtifact,
    verifier_source: InputArtifact,
    cache_source: InputArtifact,
}

struct Candidate {
    inputs: VerificationInputs,
    artifacts: Vec<InputArtifact>,
    candidate_digest: String,
    tree_digest: String,
    input_bytes: u64,
    evidence: Vec<u8>,
    evidence_digest: String,
}

#[derive(Default)]
struct Samples {
    cold_record_ns: Vec<u64>,
    warm_reuse_ns: Vec<u64>,
    changed_candidate_miss_ns: Vec<u64>,
    fresh_full_read_ns: Vec<u64>,
    changed_candidate_full_read_ns: Vec<u64>,
}

fn validate_args(args: &Args, shared_bytes: u64) -> TrialResult<()> {
    if args.iterations == 0 || args.iterations > MAX_ITERATIONS {
        return Err(format!("--iterations must be in 1..={MAX_ITERATIONS}").into());
    }
    if args.warmup > MAX_WARMUP {
        return Err(format!("--warmup must be at most {MAX_WARMUP}").into());
    }
    if args.candidate_bytes == 0 || args.candidate_bytes > MAX_CANDIDATE_BYTES {
        return Err(format!("--candidate-bytes must be in 1..={MAX_CANDIDATE_BYTES}").into());
    }
    let candidate_bytes = u64::try_from(args.candidate_bytes)?;
    let per_read = shared_bytes
        .checked_add(candidate_bytes)
        .and_then(|bytes| bytes.checked_add(candidate_bytes))
        .ok_or_else(|| io::Error::other("full-read byte estimate overflow"))?;
    let sample_count = args
        .iterations
        .checked_add(args.warmup)
        .and_then(|count| count.checked_mul(2))
        .ok_or_else(|| io::Error::other("full-read sample count overflow"))?;
    let full_read_bytes = per_read
        .checked_mul(u64::try_from(sample_count)?)
        .ok_or_else(|| io::Error::other("full-read byte estimate overflow"))?;
    if full_read_bytes > MAX_FRESH_READ_BYTES {
        return Err(format!(
            "requested fresh reads exceed the trial limit of {MAX_FRESH_READ_BYTES} bytes"
        )
        .into());
    }
    Ok(())
}

fn splitmix64(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

fn fixture_bytes(seed: u64, length: usize) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(length);
    let mut state = seed;
    while bytes.len() < length {
        state = splitmix64(state);
        let chunk = state.to_le_bytes();
        let remaining = length - bytes.len();
        bytes.extend_from_slice(&chunk[..remaining.min(chunk.len())]);
    }
    bytes
}

fn command_output(program: &str, arg: &str) -> TrialResult<Vec<u8>> {
    let output = Command::new(program).arg(arg).output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "could not identify {program}: {}",
            String::from_utf8_lossy(&output.stderr)
        ))
        .into());
    }
    Ok(output.stdout)
}

fn trial_signing_key() -> TrialResult<ring::signature::Ed25519KeyPair> {
    ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
        .map_err(|_| io::Error::other("invalid test signing seed").into())
}

fn trial_access(store: &ArtifactStore) -> TrialResult<AuthorizedAccess> {
    let scope = ArtifactAccessScope::new("trial-tenant", "trial-repository")?;
    let signer = trial_signing_key()?;
    let signature = signer.sign(&signed_scope_payload(&scope));
    let binding = encode_signed_binding(&scope, signature.as_ref())?;
    Ok(store.authorize_signed_binding(&binding)?)
}

fn trial_cache_access(cache_root: &Path) -> TrialResult<AuthorizedAccess> {
    let signer = trial_signing_key()?;
    let scope = ArtifactAccessScope::new("trial-tenant", "trial-repository")?;
    let signature = signer.sign(&signed_scope_payload(&scope));
    let binding = encode_signed_binding(&scope, signature.as_ref())?;
    Ok(VerificationCache::authorize_signed_binding(
        cache_root, &binding,
    )?)
}

fn open_trial_store(root: &Path) -> TrialResult<ArtifactStore> {
    let signer = trial_signing_key()?;
    Ok(ArtifactStore::initialize_with_trusted_caller_authority(
        root,
        signer.public_key().as_ref(),
    )?)
}

fn store_input(
    store: &ArtifactStore,
    name: &'static str,
    bytes: &[u8],
) -> TrialResult<InputArtifact> {
    let byte_len = u64::try_from(bytes.len())?;
    let access = trial_access(store)?;
    let digest = store.put_scoped(&access, bytes)?;
    Ok(InputArtifact {
        name,
        digest,
        byte_len,
    })
}

fn prepare_shared_inputs(store: &ArtifactStore, seed: u64) -> TrialResult<SharedInputs> {
    let base_bytes = fixture_bytes(seed ^ 0x4241_5345_0000_0001, BASE_BYTES);
    let rustc = command_output("rustc", "-Vv")?;
    let cargo = command_output("cargo", "-V")?;
    Ok(SharedInputs {
        base: store_input(store, "base_snapshot", &base_bytes)?,
        lockfile: store_input(store, "workspace_lockfile", WORKSPACE_LOCKFILE)?,
        compiler: store_input(store, "compiler_identity", &rustc)?,
        cargo: store_input(store, "cargo_identity", &cargo)?,
        policy: store_input(store, "verification_policy", POLICY_BYTES)?,
        test_manifest: store_input(store, "test_manifest", TEST_MANIFEST)?,
        package_manifest: store_input(store, "package_manifest", PACKAGE_MANIFEST)?,
        verifier_source: store_input(store, "verifier_source", VERIFIER_SOURCE)?,
        cache_source: store_input(store, "cache_source", CACHE_SOURCE)?,
    })
}

impl SharedInputs {
    fn artifacts(&self) -> Vec<InputArtifact> {
        vec![
            self.base.clone(),
            self.lockfile.clone(),
            self.compiler.clone(),
            self.cargo.clone(),
            self.policy.clone(),
            self.test_manifest.clone(),
            self.package_manifest.clone(),
            self.verifier_source.clone(),
            self.cache_source.clone(),
        ]
    }

    fn byte_len(&self) -> TrialResult<u64> {
        self.artifacts().iter().try_fold(0_u64, |total, artifact| {
            total
                .checked_add(artifact.byte_len)
                .ok_or_else(|| io::Error::other("shared input size overflow").into())
        })
    }
}

fn prepare_candidate(
    store: &ArtifactStore,
    shared: &SharedInputs,
    candidate_bytes: &[u8],
) -> TrialResult<Candidate> {
    let candidate = store_input(store, "candidate_artifact", candidate_bytes)?;
    let tree_bytes = format!(
        "verification-reuse-tree-v1\nbase={}\ncandidate={}\nlockfile={}\n",
        shared.base.digest, candidate.digest, shared.lockfile.digest
    );
    let tree = store_input(store, "candidate_tree", tree_bytes.as_bytes())?;
    let mut artifacts = shared.artifacts();
    artifacts.push(candidate.clone());
    artifacts.push(tree.clone());
    let input_bytes = artifacts.iter().try_fold(0_u64, |total, artifact| {
        total
            .checked_add(artifact.byte_len)
            .ok_or_else(|| io::Error::other("candidate input size overflow"))
    })?;
    let target = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let inputs = VerificationInputs::new(
        &tree.digest,
        &shared.compiler.digest,
        &shared.policy.digest,
        [
            ("artifact".to_owned(), candidate.digest.clone()),
            ("base".to_owned(), shared.base.digest.clone()),
            (
                "cache_source".to_owned(),
                shared.cache_source.digest.clone(),
            ),
            ("cargo".to_owned(), shared.cargo.digest.clone()),
            ("lockfile".to_owned(), shared.lockfile.digest.clone()),
            ("package".to_owned(), "scarlett-runtime".to_owned()),
            (
                "package_manifest".to_owned(),
                shared.package_manifest.digest.clone(),
            ),
            ("required_tests".to_owned(), REQUIRED_TESTS.to_owned()),
            ("target".to_owned(), target),
            (
                "test_manifest".to_owned(),
                shared.test_manifest.digest.clone(),
            ),
            (
                "verifier_source".to_owned(),
                shared.verifier_source.digest.clone(),
            ),
        ],
    )?;
    Ok(Candidate {
        inputs,
        artifacts,
        candidate_digest: candidate.digest,
        tree_digest: tree.digest,
        input_bytes,
        evidence: Vec::new(),
        evidence_digest: String::new(),
    })
}

fn full_read_verification(
    store: &ArtifactStore,
    candidate: &Candidate,
    access: &AuthorizedAccess,
) -> TrialResult<Vec<u8>> {
    let mut read_bytes = 0_u64;
    for artifact in &candidate.artifacts {
        let bytes = store.get_scoped(&artifact.digest, &access)?;
        let observed_len = u64::try_from(bytes.len())?;
        if observed_len != artifact.byte_len {
            return Err(io::Error::other(format!(
                "full read returned the wrong length for {}",
                artifact.name
            ))
            .into());
        }
        read_bytes = read_bytes
            .checked_add(observed_len)
            .ok_or_else(|| io::Error::other("full-read byte count overflow"))?;
    }
    if read_bytes != candidate.input_bytes {
        return Err(io::Error::other("full-read byte accounting mismatch").into());
    }
    let input_key = candidate.inputs.key()?;
    Ok(serde_json::to_vec(&json!({
        "format": "scarlett-verification-reuse-trial-evidence-v1",
        "input_key": input_key,
        "tree": candidate.tree_digest,
        "candidate_artifact": candidate.candidate_digest,
        "input_artifact_count": candidate.artifacts.len(),
        "input_bytes": read_bytes,
        "result": "all_content_addressed_inputs_read_and_checked",
    }))?)
}

fn initialize_evidence(store: &ArtifactStore, candidate: &mut Candidate) -> TrialResult<()> {
    let access = trial_access(store)?;
    candidate.evidence = full_read_verification(store, candidate, &access)?;
    candidate.evidence_digest = blake3::hash(&candidate.evidence).to_hex().to_string();
    Ok(())
}

fn validate_evidence(
    actual: Option<CachedEvidence>,
    candidate: &Candidate,
    input_key: &str,
) -> TrialResult<()> {
    let actual = actual.ok_or_else(|| io::Error::other("expected cached evidence was absent"))?;
    if actual.input_key() != input_key
        || actual.artifact_digest() != candidate.evidence_digest
        || actual.bytes() != candidate.evidence
    {
        return Err(io::Error::other("cached evidence did not match its exact inputs").into());
    }
    Ok(())
}

fn cold_record_sample(
    cache: &VerificationCache,
    access: &AuthorizedAccess,
    candidate: &Candidate,
    input_key: &str,
) -> TrialResult<u64> {
    if cache.get(&candidate.inputs, access)?.is_some() {
        return Err(io::Error::other("cold-record cache namespace was not empty").into());
    }
    let start = Instant::now();
    let recorded =
        cache.record_after_verification(&candidate.inputs, &candidate.evidence, access)?;
    let elapsed_ns = u64::try_from(start.elapsed().as_nanos())?;
    validate_evidence(Some(recorded), candidate, input_key)?;
    validate_evidence(cache.get(&candidate.inputs, access)?, candidate, input_key)?;
    Ok(elapsed_ns)
}

fn cold_record_in_fresh_namespace(
    parent: &Path,
    candidate: &Candidate,
    input_key: &str,
) -> TrialResult<u64> {
    let directory = tempfile::tempdir_in(parent)?;
    let cache = VerificationCache::open_with_trusted_caller_authority(
        directory.path(),
        trial_signing_key()?.public_key().as_ref(),
    )?;
    let access = trial_cache_access(directory.path())?;
    cold_record_sample(&cache, &access, candidate, input_key)
}

fn timed_hit(
    cache: &VerificationCache,
    access: &AuthorizedAccess,
    candidate: &Candidate,
    input_key: &str,
) -> TrialResult<u64> {
    let start = Instant::now();
    let result = cache.get(&candidate.inputs, access)?;
    let elapsed_ns = u64::try_from(start.elapsed().as_nanos())?;
    validate_evidence(result, candidate, input_key)?;
    Ok(elapsed_ns)
}

fn timed_miss(
    cache: &VerificationCache,
    access: &AuthorizedAccess,
    candidate: &Candidate,
) -> TrialResult<u64> {
    let start = Instant::now();
    let result = cache.get(&candidate.inputs, access)?;
    let elapsed_ns = u64::try_from(start.elapsed().as_nanos())?;
    if result.is_some() {
        return Err(io::Error::other("changed candidate unexpectedly reused old evidence").into());
    }
    Ok(elapsed_ns)
}

fn timed_full_read(
    store: &ArtifactStore,
    candidate: &Candidate,
    access: &AuthorizedAccess,
) -> TrialResult<u64> {
    let start = Instant::now();
    let evidence = full_read_verification(store, candidate, access)?;
    let elapsed_ns = u64::try_from(start.elapsed().as_nanos())?;
    if evidence != candidate.evidence {
        return Err(io::Error::other("fresh full-read evidence differed from preflight").into());
    }
    Ok(elapsed_ns)
}

fn run_candidate_pair(
    store: &ArtifactStore,
    store_access: &AuthorizedAccess,
    access: &AuthorizedAccess,
    cache: &VerificationCache,
    original: &Candidate,
    original_key: &str,
    changed: &Candidate,
    changed_key: &str,
    samples: Option<&mut Samples>,
    iterations: usize,
) -> TrialResult<()> {
    let mut samples = samples;
    for iteration in 0..iterations {
        if iteration % 2 == 0 {
            let warm = timed_hit(cache, access, original, original_key)?;
            let fresh = timed_full_read(store, original, store_access)?;
            let miss = timed_miss(cache, access, changed)?;
            let changed_fresh = timed_full_read(store, changed, store_access)?;
            if let Some(samples) = samples.as_deref_mut() {
                samples.warm_reuse_ns.push(warm);
                samples.fresh_full_read_ns.push(fresh);
                samples.changed_candidate_miss_ns.push(miss);
                samples.changed_candidate_full_read_ns.push(changed_fresh);
            }
        } else {
            let fresh = timed_full_read(store, original, store_access)?;
            let warm = timed_hit(cache, access, original, original_key)?;
            let changed_fresh = timed_full_read(store, changed, store_access)?;
            let miss = timed_miss(cache, access, changed)?;
            if let Some(samples) = samples.as_deref_mut() {
                samples.warm_reuse_ns.push(warm);
                samples.fresh_full_read_ns.push(fresh);
                samples.changed_candidate_miss_ns.push(miss);
                samples.changed_candidate_full_read_ns.push(changed_fresh);
            }
        }
        if changed_key == original_key {
            return Err(io::Error::other("candidate mutation did not change the input key").into());
        }
    }
    Ok(())
}

fn percentile(sorted: &[u64], numerator: usize, denominator: usize) -> u64 {
    let rank = sorted.len() * numerator;
    let index = rank.div_ceil(denominator).saturating_sub(1);
    sorted[index.min(sorted.len() - 1)]
}

fn summarize(samples: &mut [u64]) -> Value {
    samples.sort_unstable();
    let total = samples
        .iter()
        .map(|sample| u128::from(*sample))
        .sum::<u128>();
    json!({
        "samples": samples.len(),
        "mean_ns": total as f64 / samples.len() as f64,
        "p50_ns": percentile(samples, 50, 100),
        "p95_ns": percentile(samples, 95, 100),
        "p99_ns": percentile(samples, 99, 100),
    })
}

fn run(args: Args) -> TrialResult<()> {
    let root = tempfile::tempdir()?;
    let store = open_trial_store(&root.path().join("inputs"))?;
    let shared = prepare_shared_inputs(&store, args.seed)?;
    validate_args(&args, shared.byte_len()?)?;

    let original_bytes = fixture_bytes(args.seed ^ 0x4341_4E44_0000_0001, args.candidate_bytes);
    let mut changed_bytes = original_bytes.clone();
    changed_bytes[0] ^= 0x80;
    let mut original = prepare_candidate(&store, &shared, &original_bytes)?;
    let mut changed = prepare_candidate(&store, &shared, &changed_bytes)?;
    initialize_evidence(&store, &mut original)?;
    initialize_evidence(&store, &mut changed)?;
    if original.candidate_digest == changed.candidate_digest
        || original.inputs.key()? == changed.inputs.key()?
        || original.evidence == changed.evidence
    {
        return Err(
            io::Error::other("changed candidate did not change its immutable identity").into(),
        );
    }
    let original_key = original.inputs.key()?;
    let changed_key = changed.inputs.key()?;
    let cache = VerificationCache::open_with_trusted_caller_authority(
        &root.path().join("cache"),
        trial_signing_key()?.public_key().as_ref(),
    )?;
    let mut samples = Samples::default();

    let cache_access = trial_cache_access(&root.path().join("cache"))?;
    let store_access = trial_access(&store)?;
    for _ in 0..args.warmup {
        cold_record_in_fresh_namespace(root.path(), &original, &original_key)?;
    }
    samples.cold_record_ns.push(cold_record_sample(
        &cache,
        &cache_access,
        &original,
        &original_key,
    )?);
    for _ in 1..args.iterations {
        samples.cold_record_ns.push(cold_record_in_fresh_namespace(
            root.path(),
            &original,
            &original_key,
        )?);
    }

    if cache.get(&changed.inputs, &cache_access)?.is_some() {
        return Err(io::Error::other("changed candidate hit during invalidation preflight").into());
    }
    run_candidate_pair(
        &store,
        &store_access,
        &cache_access,
        &cache,
        &original,
        &original_key,
        &changed,
        &changed_key,
        None,
        args.warmup,
    )?;
    run_candidate_pair(
        &store,
        &store_access,
        &cache_access,
        &cache,
        &original,
        &original_key,
        &changed,
        &changed_key,
        Some(&mut samples),
        args.iterations,
    )?;

    let report = json!({
        "trial": "verification_reuse",
        "scope": {
            "actual_cache_api": ["VerificationCache::record_after_verification", "VerificationCache::get"],
            "fresh_baseline": "ArtifactStore::get_scoped on every exact keyed input; each read rechecks the artifact index and content digest",
            "cargo_tests_run": false,
            "independent_verifier_run": false,
            "publication_authority": false,
            "compilation_speed_measured": false,
        },
        "methodology": {
            "cold_record": "record_after_verification into a fresh empty cache namespace; cache open and absent-key check are outside timing",
            "warm_reuse": "get exact unchanged inputs and compare returned key, evidence digest, and bytes",
            "changed_candidate_invalidation": "get changed candidate inputs absent from the cache and require a miss",
            "fresh_full_read": "read every content-addressed input anew and compare deterministic evidence with preflight",
            "pair_order": "warm reuse and fresh reads alternate order per sample",
            "filesystem_page_cache_flushed": false,
            "candidate_payload": "deterministic synthetic fixture; common inputs include this checkout's Cargo.lock, package manifest, verifier source, and cache source",
            "evidence_note": "trial evidence records fixture artifact-integrity checks; it is not verifier attestation or publication approval",
        },
        "parameters": {
            "iterations": args.iterations,
            "warmup": args.warmup,
            "candidate_bytes": args.candidate_bytes,
            "seed": args.seed,
        },
        "inputs": {
            "original_candidate_digest": original.candidate_digest,
            "changed_candidate_digest": changed.candidate_digest,
            "original_input_key": original_key,
            "changed_input_key": changed_key,
            "input_artifact_count": original.artifacts.len(),
            "original_input_bytes": original.input_bytes,
            "changed_input_bytes": changed.input_bytes,
            "changed_candidate_same_length": original.input_bytes == changed.input_bytes,
        },
        "correctness": {
            "original_preflight_full_read_matches_cached_evidence": true,
            "changed_preflight_full_read_produces_distinct_evidence": true,
            "warm_cache_hits": args.iterations,
            "changed_candidate_cache_misses": args.iterations,
            "original_full_read_matches_evidence": args.iterations,
            "changed_candidate_full_read_matches_evidence": args.iterations,
            "mismatches": 0,
        },
        "measurements": {
            "cold_record": summarize(&mut samples.cold_record_ns),
            "warm_reuse": summarize(&mut samples.warm_reuse_ns),
            "changed_candidate_cache_miss": summarize(&mut samples.changed_candidate_miss_ns),
            "fresh_full_read_verification_original": summarize(&mut samples.fresh_full_read_ns),
            "fresh_full_read_verification_changed_candidate": summarize(&mut samples.changed_candidate_full_read_ns),
        },
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn main() -> TrialResult<()> {
    run(Args::parse())
}
