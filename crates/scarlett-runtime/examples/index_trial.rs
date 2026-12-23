//! M7 benchmark of repeated checked immutable-artifact reads versus raw object reads.
//!
//! The trial seeds the public [`ArtifactStore`] before timing, then repeatedly
//! calls `ArtifactStore::get_scoped` for its already-published rkyv index and object.
//! Its native baseline is `std::fs::read` of that same object file: it does not
//! parse the index or verify the content digest. Payloads are deterministic
//! synthetic diagnostic/log text, not captured production data.
//!
//! Each workload reports preflight validation, logical file sizes, filesystem-
//! reported allocated bytes, and per-call timings independently. Timed accesses
//! alternate checked-get/native-read order to reduce fixed-order bias. The OS
//! page cache is not flushed; this trial measures repeated access, not cold I/O.
//! Timings include API, file-read and allocation costs and one `Instant` pair;
//! one run does not establish a general speedup or confidence interval.
//!
//! Run: `cargo run --release -p scarlett-runtime --example index_trial`
//! Use `--help` for repeat count and persistent store-root options.

use clap::Parser;
use ring::signature::KeyPair;
use scarlett_runtime::artifacts::{
    ArtifactStore,
    access::{ArtifactAccessScope, AuthorizedAccess, encode_signed_binding, signed_scope_payload},
};
use serde_json::{Value, json};
use std::error::Error;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

const DEFAULT_SEED: u64 = 0x4D37_4152_5449_4641;
const SMALL_BYTES: usize = 8 * 1024;
const LARGE_BYTES: usize = 1024 * 1024;
const DEFAULT_ITERATIONS: usize = 256;
const DEFAULT_WARMUP: usize = 16;
const MAX_ITERATIONS: usize = 100_000;
const MAX_WARMUP: usize = 10_000;
const MAX_MISSING_PROBES: u64 = 1024;

type TrialResult<T> = Result<T, Box<dyn Error>>;

#[derive(Parser)]
#[command(
    name = "index_trial",
    about = "Benchmark checked immutable artifact reads"
)]
struct Args {
    /// Store root. Defaults to an isolated temporary directory removed on exit.
    #[arg(long, value_name = "DIR")]
    root: Option<PathBuf>,
    /// Timed reads per path and workload.
    #[arg(long, default_value_t = DEFAULT_ITERATIONS)]
    iterations: usize,
    /// Untimed reads per path and workload.
    #[arg(long, default_value_t = DEFAULT_WARMUP)]
    warmup: usize,
    /// Stable seed for synthetic record variation.
    #[arg(long, default_value_t = DEFAULT_SEED)]
    seed: u64,
}

#[derive(Clone, Copy)]
enum RecordKind {
    Diagnostics,
    Logs,
}

#[derive(Clone, Copy)]
struct Workload {
    name: &'static str,
    kind: RecordKind,
    bytes: usize,
    tag: u64,
}

const WORKLOADS: [Workload; 4] = [
    Workload {
        name: "small_diagnostics",
        kind: RecordKind::Diagnostics,
        bytes: SMALL_BYTES,
        tag: 1,
    },
    Workload {
        name: "large_diagnostics",
        kind: RecordKind::Diagnostics,
        bytes: LARGE_BYTES,
        tag: 2,
    },
    Workload {
        name: "small_logs",
        kind: RecordKind::Logs,
        bytes: SMALL_BYTES,
        tag: 3,
    },
    Workload {
        name: "large_logs",
        kind: RecordKind::Logs,
        bytes: LARGE_BYTES,
        tag: 4,
    },
];

struct PreparedWorkload {
    spec: Workload,
    payload: Vec<u8>,
    digest: String,
    object_path: PathBuf,
    object_file: FileSize,
    index_file: FileSize,
    preflight_checked_matches: bool,
    preflight_native_matches: bool,
    negative_control: NegativeControl,
}

#[derive(Clone, Copy)]
struct FileSize {
    logical_bytes: u64,
    allocated_bytes: Option<u64>,
}

struct NegativeControl {
    missing_digest: String,
    malformed_digest_expected: &'static str,
    malformed_digest_observed: String,
    missing_digest_expected: &'static str,
    missing_digest_observed: String,
    corrupted_index_expected: &'static str,
    corrupted_index_observed: String,
    corrupted_object_expected: &'static str,
    corrupted_object_observed: String,
    digest_matches_primary: bool,
    mismatches: usize,
}

#[derive(Default, Clone, Copy)]
struct MismatchCounts {
    checked_vs_expected: usize,
    native_vs_expected: usize,
    checked_vs_native: usize,
}

#[derive(Default)]
struct Mismatches {
    warmup: MismatchCounts,
    timed: MismatchCounts,
}

fn validate_args(args: &Args) -> TrialResult<()> {
    if args.iterations == 0 || args.iterations > MAX_ITERATIONS {
        return Err(format!("--iterations must be in 1..={MAX_ITERATIONS}").into());
    }
    if args.warmup > MAX_WARMUP {
        return Err(format!("--warmup must be at most {MAX_WARMUP}").into());
    }
    Ok(())
}

fn splitmix64(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

fn diagnostic_record(seed: u64, row: u64) -> String {
    let bits = splitmix64(seed ^ row);
    let symbol = match bits % 4 {
        0 => "ArtifactStore",
        1 => "VerificationInputs",
        2 => "CachedEvidence",
        _ => "VerificationCache",
    };
    let line = 20 + (bits % 900);
    let column = 1 + ((bits >> 12) % 80);
    let code = 0x4100 + ((bits >> 24) % 0x0EFF);
    format!(
        "error[E{code:04X}]: unresolved import `scarlett_runtime::artifacts::{symbol}`\n  --> crates/scarlett-runtime/src/artifacts/verification.rs:{line}:{column}\n   |\n{line:4} | use scarlett_runtime::artifacts::{symbol};\n   |     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ no `{symbol}` in `artifacts`\n   = help: check the immutable artifact index and crate exports\n\n"
    )
}

fn log_record(seed: u64, row: u64) -> String {
    let bits = splitmix64(seed ^ row.rotate_left(17));
    let level = match bits % 4 {
        0 => "INFO",
        1 => "WARN",
        2 => "DEBUG",
        _ => "ERROR",
    };
    let operation = match (bits >> 3) % 3 {
        0 => "artifact_get",
        1 => "index_validate",
        _ => "object_hash",
    };
    let minute = (bits >> 8) % 60;
    let second = (bits >> 16) % 60;
    let millis = (bits >> 24) % 1000;
    let elapsed = (bits >> 36) % 25_000;
    format!(
        "2026-01-01T12:{minute:02}:{second:02}.{millis:03}Z {level} scarlett_runtime::artifacts request_id=req-{bits:016x} operation={operation} bytes={} elapsed_us={elapsed} outcome=verified\n",
        256 + (bits % 1_048_320)
    )
}

fn payload(spec: Workload, seed: u64) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(spec.bytes);
    let mut row = 0u64;
    while bytes.len() < spec.bytes {
        let record = match spec.kind {
            RecordKind::Diagnostics => diagnostic_record(seed ^ spec.tag, row),
            RecordKind::Logs => log_record(seed ^ spec.tag, row),
        };
        let remaining = spec.bytes - bytes.len();
        let take = remaining.min(record.len());
        bytes.extend_from_slice(&record.as_bytes()[..take]);
        row = row.wrapping_add(1);
    }
    bytes
}

fn file_size(path: &Path) -> io::Result<FileSize> {
    let metadata = fs::metadata(path)?;
    Ok(FileSize {
        logical_bytes: metadata.len(),
        allocated_bytes: allocated_bytes(&metadata),
    })
}

#[cfg(unix)]
fn allocated_bytes(metadata: &Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    metadata.blocks().checked_mul(512)
}

#[cfg(not(unix))]
fn allocated_bytes(_metadata: &Metadata) -> Option<u64> {
    None
}

fn trial_signing_key() -> io::Result<ring::signature::Ed25519KeyPair> {
    ring::signature::Ed25519KeyPair::from_seed_unchecked(&[7; 32])
        .map_err(|_| io::Error::other("invalid trial signing seed"))
}

fn open_trial_store(root: &Path) -> io::Result<ArtifactStore> {
    let signer = trial_signing_key()?;
    ArtifactStore::initialize_with_trusted_caller_authority(root, signer.public_key().as_ref())
}

fn trial_access(store: &ArtifactStore) -> io::Result<AuthorizedAccess> {
    let scope = ArtifactAccessScope::new("trial-tenant", "trial-repository")?;
    let signer = trial_signing_key()?;
    let signature = signer.sign(&signed_scope_payload(&scope));
    let binding = encode_signed_binding(&scope, signature.as_ref())?;
    store.authorize_signed_binding(&binding)
}

fn checked_error(store: &ArtifactStore, digest: &str) -> String {
    let access = match trial_access(store) {
        Ok(access) => access,
        Err(error) => return format!("{:?}", error.kind()),
    };
    match store.get_scoped(digest, &access) {
        Ok(_) => "ok".to_owned(),
        Err(error) => format!("{:?}", error.kind()),
    }
}

fn candidate_missing_digest(store: &ArtifactStore, present_digest: &str) -> io::Result<String> {
    for nonce in 0..MAX_MISSING_PROBES {
        let digest =
            blake3::hash(format!("scarlett-index-trial-missing-probe-v1:{nonce}").as_bytes())
                .to_hex()
                .to_string();
        if digest != present_digest && checked_error(store, &digest) == "PermissionDenied" {
            return Ok(digest);
        }
    }
    Err(io::Error::other(
        "could not find an absent artifact probe digest",
    ))
}

fn temporary_probe_store() -> io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("scarlett-index-trial-probe-")
        .tempdir()
}

fn probe_negative_controls(
    store: &ArtifactStore,
    digest: &str,
    object_path: &Path,
) -> io::Result<NegativeControl> {
    let malformed = "../not-an-artifact";
    let missing_digest = candidate_missing_digest(store, digest)?;
    let malformed_digest_expected = "InvalidInput";
    let missing_digest_expected = "PermissionDenied";
    let corrupted_index_expected = "InvalidData";
    let corrupted_object_expected = "InvalidData";
    let malformed_digest_observed = checked_error(store, malformed);
    let missing_digest_observed = checked_error(store, &missing_digest);
    let object_bytes = fs::read(object_path)?;

    let corrupt_index_root = temporary_probe_store()?;
    let corrupt_index = open_trial_store(corrupt_index_root.path())?;
    let index_access = trial_access(&corrupt_index)?;
    let index_digest = corrupt_index.put_scoped(&index_access, &object_bytes)?;
    let corrupt_index_path = corrupt_index_root
        .path()
        .join("indexes")
        .join(&index_digest[..2])
        .join(format!("{index_digest}.rkyv"));
    fs::write(&corrupt_index_path, b"bad index")?;
    let corrupted_index_observed = checked_error(&corrupt_index, &index_digest);

    let corrupt_object_root = temporary_probe_store()?;
    let corrupt_object = open_trial_store(corrupt_object_root.path())?;
    let object_access = trial_access(&corrupt_object)?;
    let object_digest = corrupt_object.put_scoped(&object_access, &object_bytes)?;
    let corrupt_object_path = corrupt_object_root
        .path()
        .join("objects")
        .join(&object_digest[..2])
        .join(&object_digest);
    fs::write(&corrupt_object_path, b"corrupt object bytes")?;
    let corrupted_object_observed = checked_error(&corrupt_object, &object_digest);
    let digest_matches_primary = index_digest == digest && object_digest == digest;
    let mismatches = usize::from(malformed_digest_observed != malformed_digest_expected)
        + usize::from(missing_digest_observed != missing_digest_expected)
        + usize::from(corrupted_index_observed != corrupted_index_expected)
        + usize::from(corrupted_object_observed != corrupted_object_expected)
        + usize::from(!digest_matches_primary);
    Ok(NegativeControl {
        missing_digest,
        malformed_digest_expected,
        malformed_digest_observed,
        missing_digest_expected,
        missing_digest_observed,
        corrupted_index_expected,
        corrupted_index_observed,
        corrupted_object_expected,
        corrupted_object_observed,
        digest_matches_primary,
        mismatches,
    })
}

fn prepare_workload(
    store: &ArtifactStore,
    root: &Path,
    spec: Workload,
    seed: u64,
) -> io::Result<PreparedWorkload> {
    let payload = payload(spec, seed);
    let access = trial_access(store)?;
    let digest = store.put_scoped(&access, &payload)?;
    let checked_bytes = store.get_scoped(&digest, &access)?;
    let object_path = root.join("objects").join(&digest[..2]).join(&digest);
    let index_path = root
        .join("indexes")
        .join(&digest[..2])
        .join(format!("{digest}.rkyv"));
    let object_file = file_size(&object_path)?;
    let index_file = file_size(&index_path)?;
    let negative_control = probe_negative_controls(store, &digest, &object_path)?;
    let native_bytes = fs::read(&object_path)?;
    Ok(PreparedWorkload {
        spec,
        preflight_checked_matches: checked_bytes == payload,
        preflight_native_matches: native_bytes == payload,
        object_file,
        index_file,
        negative_control,
        payload,
        digest,
        object_path,
    })
}

fn timed_checked(
    store: &ArtifactStore,
    item: &PreparedWorkload,
    access: &AuthorizedAccess,
) -> TrialResult<(u64, bool)> {
    let start = Instant::now();
    let bytes = store.get_scoped(&item.digest, access)?;
    let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    Ok((elapsed_ns, bytes == item.payload))
}

fn timed_native(item: &PreparedWorkload) -> TrialResult<(u64, bool)> {
    let start = Instant::now();
    let bytes = fs::read(&item.object_path)?;
    let elapsed_ns = u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX);
    Ok((elapsed_ns, bytes == item.payload))
}

fn run_warmup(
    store: &ArtifactStore,
    item: &PreparedWorkload,
    access: &AuthorizedAccess,
    warmup: usize,
) -> TrialResult<MismatchCounts> {
    let mut mismatches = MismatchCounts::default();
    for iteration in 0..warmup {
        let (checked_bytes, native_bytes) = if iteration % 2 == 0 {
            (
                store.get_scoped(&item.digest, access)?,
                fs::read(&item.object_path)?,
            )
        } else {
            let native_bytes = fs::read(&item.object_path)?;
            let checked_bytes = store.get_scoped(&item.digest, access)?;
            (checked_bytes, native_bytes)
        };
        let checked_ok = checked_bytes == item.payload;
        let native_ok = native_bytes == item.payload;
        mismatches.checked_vs_expected += usize::from(!checked_ok);
        mismatches.native_vs_expected += usize::from(!native_ok);
        mismatches.checked_vs_native += usize::from(checked_ok != native_ok);
    }
    Ok(mismatches)
}

fn run_timed(
    store: &ArtifactStore,
    item: &PreparedWorkload,
    access: &AuthorizedAccess,
    iterations: usize,
) -> TrialResult<(Vec<u64>, Vec<u64>, MismatchCounts)> {
    let mut checked_ns = Vec::with_capacity(iterations);
    let mut native_ns = Vec::with_capacity(iterations);
    let mut mismatches = MismatchCounts::default();
    for iteration in 0..iterations {
        let (checked_elapsed, checked_ok, native_elapsed, native_ok) = if iteration % 2 == 0 {
            let (elapsed, ok) = timed_checked(store, item, access)?;
            let (native, native_ok) = timed_native(item)?;
            (elapsed, ok, native, native_ok)
        } else {
            let (native, native_ok) = timed_native(item)?;
            let (elapsed, ok) = timed_checked(store, item, access)?;
            (elapsed, ok, native, native_ok)
        };
        checked_ns.push(checked_elapsed);
        native_ns.push(native_elapsed);
        mismatches.checked_vs_expected += usize::from(!checked_ok);
        mismatches.native_vs_expected += usize::from(!native_ok);
        mismatches.checked_vs_native += usize::from(checked_ok != native_ok);
    }
    Ok((checked_ns, native_ns, mismatches))
}

fn percentile(sorted: &[u64], numerator: usize, denominator: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = sorted.len().saturating_mul(numerator).div_ceil(denominator);
    sorted[rank.saturating_sub(1).min(sorted.len() - 1)]
}

fn stats(samples: &mut [u64]) -> Value {
    samples.sort_unstable();
    let total: u128 = samples.iter().map(|&sample| u128::from(sample)).sum();
    let mean_ns = if samples.is_empty() {
        0.0
    } else {
        total as f64 / samples.len() as f64
    };
    json!({
        "samples": samples.len(),
        "mean_ns": mean_ns,
        "p50_ns": percentile(samples, 50, 100),
        "p95_ns": percentile(samples, 95, 100),
        "p99_ns": percentile(samples, 99, 100),
    })
}

fn size_report(size: FileSize) -> Value {
    json!({ "logical_bytes": size.logical_bytes })
}

fn total_allocated_bytes(object: FileSize, index: FileSize) -> Option<u64> {
    object
        .allocated_bytes
        .zip(index.allocated_bytes)
        .and_then(|(object, index)| object.checked_add(index))
}

fn physical_bytes_report(item: &PreparedWorkload) -> Value {
    json!({
        "object_filesystem_allocated_bytes": item.object_file.allocated_bytes,
        "index_filesystem_allocated_bytes": item.index_file.allocated_bytes,
        "combined_filesystem_allocated_bytes": total_allocated_bytes(item.object_file, item.index_file),
        "measurement": "filesystem allocated blocks from metadata (Unix st_blocks * 512); not measured device read traffic",
    })
}

fn sizes_report(item: &PreparedWorkload) -> Value {
    json!({
        "requested_payload_bytes": item.spec.bytes,
        "observed_payload_bytes": item.payload.len(),
        "object_file": size_report(item.object_file),
        "checked_index_file": size_report(item.index_file),
        "logical_read_bytes_per_access": {
            "checked_store_get_object_plus_index": item.object_file.logical_bytes.checked_add(item.index_file.logical_bytes),
            "native_object_read": item.object_file.logical_bytes,
        },
    })
}

fn payload_report(item: &PreparedWorkload, seed: u64) -> Value {
    json!({
        "kind": match item.spec.kind {
            RecordKind::Diagnostics => "synthetic_compiler_diagnostics",
            RecordKind::Logs => "synthetic_structured_runtime_logs",
        },
        "seed": seed,
        "requested_bytes": item.spec.bytes,
        "observed_bytes": item.payload.len(),
        "digest": item.digest,
    })
}

fn validation_report(item: &PreparedWorkload) -> Value {
    let negative = &item.negative_control;
    let content_mismatches =
        usize::from(!item.preflight_checked_matches) + usize::from(!item.preflight_native_matches);
    json!({
        "checked_get_matches_payload": item.preflight_checked_matches,
        "native_read_matches_payload": item.preflight_native_matches,
        "content_mismatches": content_mismatches,
        "negative_controls": {
            "malformed_digest": {
                "expected_error_kind": negative.malformed_digest_expected,
                "observed": negative.malformed_digest_observed,
            },
            "absent_digest": {
                "digest": negative.missing_digest,
                "expected_error_kind": negative.missing_digest_expected,
                "observed": negative.missing_digest_observed,
            },
            "corrupted_index": {
                "expected_error_kind": negative.corrupted_index_expected,
                "observed": negative.corrupted_index_observed,
            },
            "corrupted_object": {
                "expected_error_kind": negative.corrupted_object_expected,
                "observed": negative.corrupted_object_observed,
            },
            "corrupt_control_digest_matches_workload": negative.digest_matches_primary,
            "mismatches": negative.mismatches,
        },
    })
}

fn timing_report(iterations: usize, warmup: usize, checked: Value, native: Value) -> Value {
    json!({
        "iterations": iterations,
        "warmup_iterations_per_path": warmup,
        "checked_store_get": checked,
        "native_object_fs_read": native,
    })
}

fn mismatch_report(mismatches: Mismatches) -> Value {
    json!({
        "warmup": {
            "checked_vs_expected": mismatches.warmup.checked_vs_expected,
            "native_vs_expected": mismatches.warmup.native_vs_expected,
            "checked_vs_native": mismatches.warmup.checked_vs_native,
        },
        "timed": {
            "checked_vs_expected": mismatches.timed.checked_vs_expected,
            "native_vs_expected": mismatches.timed.native_vs_expected,
            "checked_vs_native": mismatches.timed.checked_vs_native,
        },
    })
}

fn workload_report(
    store: &ArtifactStore,
    item: PreparedWorkload,
    iterations: usize,
    warmup: usize,
    seed: u64,
) -> TrialResult<Value> {
    let access = trial_access(store)?;
    let warmup_mismatches = run_warmup(store, &item, &access, warmup)?;
    let (mut checked_samples, mut native_samples, timed_mismatches) =
        run_timed(store, &item, &access, iterations)?;
    let mismatches = Mismatches {
        warmup: warmup_mismatches,
        timed: timed_mismatches,
    };
    let checked_timing = stats(&mut checked_samples);
    let native_timing = stats(&mut native_samples);
    let validation = validation_report(&item);
    let payload = payload_report(&item, seed);
    let sizes = sizes_report(&item);
    let physical_bytes = physical_bytes_report(&item);
    let timing = timing_report(iterations, warmup, checked_timing, native_timing);
    Ok(json!({
        "name": item.spec.name,
        "payload": payload,
        "preflight_validation": validation,
        "sizes": sizes,
        "physical_bytes": physical_bytes,
        "timing": timing,
        "negative_mismatches": mismatch_report(mismatches),
    }))
}

fn temporary_root() -> io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("scarlett-index-trial-")
        .tempdir()
}

fn execute(args: Args) -> TrialResult<Value> {
    validate_args(&args)?;
    let temporary = if args.root.is_none() {
        Some(temporary_root()?)
    } else {
        None
    };
    let root = args
        .root
        .as_deref()
        .or_else(|| temporary.as_ref().map(tempfile::TempDir::path))
        .ok_or("trial root is unavailable")?;
    fs::create_dir_all(root)?;
    let root = fs::canonicalize(root)?;
    let store = open_trial_store(&root)?;
    let mut reports = Vec::with_capacity(WORKLOADS.len());
    for spec in WORKLOADS {
        let item = prepare_workload(&store, &root, spec, args.seed)?;
        reports.push(workload_report(
            &store,
            item,
            args.iterations,
            args.warmup,
            args.seed,
        )?);
    }
    Ok(json!({
        "trial": "index_trial",
        "run_seed": args.seed,
        "seed": args.seed,
        "iterations_per_path_per_workload": args.iterations,
        "warmup_iterations_per_path_per_workload": args.warmup,
        "timing_order": "alternating_checked_first_and_native_first",
        "timing_scope": {
            "checked": "ArtifactStore::get_scoped validates the checked immutable rkyv index, reads the bounded object, and recomputes its BLAKE3 digest",
            "native": "std::fs::read loads the same object file without index or content-integrity validation",
        },
        "timing_limits": [
            "All accesses are repeated; the OS page cache is not flushed and no cold-I/O claim is made.",
            "Native baseline intentionally omits index validation and content hashing; it is not equivalent verification.",
            "One invocation reports samples and nearest-rank percentiles, not run-to-run uncertainty.",
        ],
        "workloads": reports,
    }))
}

fn main() {
    match execute(Args::parse()) {
        Ok(report) => println!("{report}"),
        Err(error) => {
            eprintln!("index_trial: {error}");
            std::process::exit(2);
        }
    }
}
