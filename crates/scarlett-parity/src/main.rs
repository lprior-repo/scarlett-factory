mod check;
mod error;
mod extract;
mod ledger;
mod manifest;
mod report;
mod row;
mod source;
mod text;
mod tests_index;

use error::{ParityError, Result, io_error};
use extract::{REFERENCE_SNAPSHOT, SourceRoots, SourceSet, extract};
use manifest::{MANIFEST_FILE, Manifest};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const VIOLATION_LINES_PER_KIND: usize = 25;

struct Options {
    command: String,
    docs: PathBuf,
    repo: PathBuf,
    fabro: Option<PathBuf>,
    mastra: Option<PathBuf>,
    passed: Option<PathBuf>,
    reference_date: Option<String>,
}

fn parse_options(args: &[String]) -> Result<Options> {
    let usage = || ParityError::Usage("scarlett-parity <generate|check|report> [--docs DIR] [--repo DIR] [--fabro-src DIR] [--mastra-src DIR] [--passed FILE] [--reference-date DATE]".to_string());
    let mut options = Options {
        command: args.first().map(ToString::to_string).ok_or_else(usage)?,
        docs: PathBuf::from("docs"),
        repo: PathBuf::from("."),
        fabro: None,
        mastra: None,
        passed: None,
        reference_date: None,
    };
    let mut rest = args.iter().skip(1);
    while let Some(flag) = rest.next() {
        let value = rest.next().ok_or_else(usage)?;
        match flag.as_str() {
            "--docs" => options.docs = PathBuf::from(value),
            "--repo" => options.repo = PathBuf::from(value),
            "--fabro-src" => options.fabro = Some(PathBuf::from(value)),
            "--mastra-src" => options.mastra = Some(PathBuf::from(value)),
            "--passed" => options.passed = Some(PathBuf::from(value)),
            "--reference-date" => options.reference_date = Some(value.to_string()),
            _ => return Err(usage()),
        }
    }
    Ok(options)
}

fn roots(options: &Options) -> SourceRoots<'_> {
    SourceRoots { fabro: options.fabro.as_deref(), mastra: options.mastra.as_deref(), docs: &options.docs }
}

fn snapshot_sha256(docs: &Path) -> Result<String> {
    let path = docs.join(REFERENCE_SNAPSHOT);
    let bytes = std::fs::read(&path).map_err(|error| io_error(&path, error))?;
    Ok(Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect())
}

fn git_head(checkout: &Path) -> Result<String> {
    let head_path = checkout.join(".git/HEAD");
    let head = std::fs::read_to_string(&head_path).map_err(|error| io_error(&head_path, error))?;
    match head.trim().strip_prefix("ref: ") {
        None => Ok(head.trim().to_string()),
        Some(name) => {
            let ref_path = checkout.join(".git").join(name);
            let sha = std::fs::read_to_string(&ref_path).map_err(|error| io_error(&ref_path, error))?;
            Ok(sha.trim().to_string())
        }
    }
}

fn generate(options: &Options) -> Result<()> {
    let (Some(fabro), Some(mastra)) = (&options.fabro, &options.mastra) else {
        return Err(ParityError::Usage("generate needs --fabro-src and --mastra-src".to_string()));
    };
    let old = ledger::load(&options.docs)?;
    let previous = Manifest::load_optional(&options.docs)?;
    let (fabro_head, mastra_head) = (git_head(fabro)?, git_head(mastra)?);
    if let Some(manifest) = &previous {
        require_pins(manifest, &fabro_head, &mastra_head)?;
    }
    let sets = extract(&roots(options))?;
    let rows = ledger::merge(&sets, old);
    ledger::write(&options.docs, &rows)?;
    let reference_date = options
        .reference_date
        .as_deref()
        .map(str::to_string)
        .or_else(|| previous.map(|manifest| manifest.reference_date))
        .ok_or_else(|| ParityError::Usage("first generate needs --reference-date".to_string()))?;
    let mut manifest = Manifest {
        fabro_pin: fabro_head,
        mastra_pin: mastra_head,
        reference_date,
        reference_sha256: snapshot_sha256(&options.docs)?,
        ..Manifest::default()
    };
    for set in &sets {
        manifest.counts.insert(set.source, set.rows.len());
    }
    ledger::write_file(&options.docs.join(MANIFEST_FILE), &manifest.render())?;
    println!("generated {} rows", rows.len());
    Ok(())
}

fn require_pins(manifest: &Manifest, fabro: &str, mastra: &str) -> Result<()> {
    if manifest.fabro_pin == fabro && manifest.mastra_pin == mastra {
        return Ok(());
    }
    Err(ParityError::Usage(format!(
        "source checkouts are at fabro {fabro} and mastra {mastra}, manifest pins fabro {} and mastra {}",
        manifest.fabro_pin, manifest.mastra_pin
    )))
}

fn actual_pins(options: &Options) -> Result<check::ActualPins> {
    Ok(check::ActualPins {
        fabro: options.fabro.as_deref().map(git_head).transpose()?,
        mastra: options.mastra.as_deref().map(git_head).transpose()?,
    })
}

fn live_sets(options: &Options) -> Result<Vec<SourceSet>> {
    extract(&roots(options))
}

fn run_check(options: &Options) -> Result<bool> {
    let rows = ledger::load(&options.docs)?;
    let manifest = Manifest::load(&options.docs)?;
    let live = live_sets(options)?;
    let inventory = tests_index::TestInventory::scan(&options.repo)?;
    let passed = match &options.passed {
        Some(path) => {
            let text = std::fs::read_to_string(path).map_err(|error| io_error(path, error))?;
            Some(tests_index::PassedTests::parse(path, &text)?)
        }
        None => None,
    };
    let sha = snapshot_sha256(&options.docs)?;
    let pins = actual_pins(options)?;
    let input = check::CheckInput { rows: &rows, manifest: &manifest, live: &live, reference_sha256: &sha, inventory: &inventory, passed: passed.as_ref() };
    let mut violations = check::check(&input);
    violations.extend(check::check_pins(&manifest, &pins));
    print_violations(&violations, rows.len());
    Ok(violations.is_empty())
}

fn print_violations(violations: &[check::Violation], rows: usize) {
    let mut kinds: std::collections::BTreeMap<&str, Vec<&check::Violation>> = std::collections::BTreeMap::new();
    for violation in violations {
        kinds.entry(violation.kind).or_default().push(violation);
    }
    for (kind, group) in &kinds {
        println!("{kind}: {}", group.len());
        for violation in group.iter().take(VIOLATION_LINES_PER_KIND) {
            println!("  {} {}", violation.id, violation.detail);
        }
    }
    println!("{} violations across {rows} rows", violations.len());
}

fn run_report(options: &Options) -> Result<()> {
    let rows = ledger::load(&options.docs)?;
    let manifest = Manifest::load(&options.docs)?;
    let live = live_sets(options)?;
    print!("{}", report::render(&rows, &manifest, &live));
    Ok(())
}

fn run(args: &[String]) -> Result<bool> {
    let options = parse_options(args)?;
    match options.command.as_str() {
        "generate" => generate(&options).map(|()| true),
        "check" => run_check(&options),
        "report" => run_report(&options).map(|()| true),
        other => Err(ParityError::Usage(format!("unknown command '{other}'"))),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}
