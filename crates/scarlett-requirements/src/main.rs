mod check;
mod error;
mod economy;
mod exclusions;
mod extract;
mod fuzz;
mod git;
mod kani_gate;
mod critical_inventory;
mod ledger;
mod loom_gate;
mod manifest;
mod merge_ci;
mod options;
mod performance_gate;
mod quality;
mod record;
mod report;
mod results;
mod row;
mod scoped_evidence;
mod scoped_release;
mod source;
mod tests_index;
mod test_stages;
mod text;

use check::{Checkout, Violation};
use error::{RequirementError, Result, io_error};
use exclusions::Exclusions;
use extract::{SourceRoots, design, extract};
use manifest::{MANIFEST_FILE, Manifest};
use options::{Options, usage};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const VIOLATION_LINES_PER_KIND: usize = 25;

fn design_sha256(docs: &Path) -> Result<String> {
    let path = docs.join(design::DESIGN_FILE);
    let bytes = std::fs::read(&path).map_err(|error| io_error(&path, error))?;
    Ok(Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn checkouts<'a>(roots: &SourceRoots<'_>, manifest: &'a Manifest) -> Result<Vec<Checkout<'a>>> {
    let checkout = |name, path: &Path, pin| {
        Ok(Checkout {
            name,
            head: git::head(path)?,
            clean: git::is_clean(path)?,
            pin,
        })
    };
    Ok(vec![
        checkout("run_api", roots.run_api, &manifest.run_api_pin)?,
        checkout("agent_api", roots.agent_api, &manifest.agent_api_pin)?,
    ])
}

fn generate(options: &Options) -> Result<()> {
    let roots = options.roots()?;
    let (run_api_pin, agent_api_pin) = match Manifest::load_optional(&options.docs)? {
        Some(manifest) => (manifest.run_api_pin, manifest.agent_api_pin),
        None => (git::head(roots.run_api)?, git::head(roots.agent_api)?),
    };
    let mut manifest = Manifest {
        run_api_pin,
        agent_api_pin,
        design_sha256: design_sha256(&options.docs)?,
        ..Manifest::default()
    };
    if let Some(Violation { id, detail, .. }) =
        check::check_checkouts(&checkouts(&roots, &manifest)?).first()
    {
        return Err(RequirementError::Usage(format!("{id}: {detail}")));
    }
    let sources = extract(&roots)?;
    let old = ledger::load(&options.docs)?;
    let mut rows = ledger::merge(&sources.rows, old);
    ledger::apply_exclusions(&mut rows, &Exclusions::load(&options.docs)?);
    ledger::write(&options.docs, &rows)?;
    for set in &sources.rows {
        manifest.counts.insert(set.source, set.rows.len());
    }
    ledger::write_file(&options.docs.join(MANIFEST_FILE), &manifest.render())?;
    println!("generated {} rows", rows.len());
    Ok(())
}

fn run_check(options: &Options) -> Result<bool> {
    let roots = options.roots()?;
    if options.results.is_empty() {
        return Err(usage(
            "check needs at least one --results file from a recorded test run",
        ));
    }
    let rows = ledger::load(&options.docs)?;
    let manifest = Manifest::load(&options.docs)?;
    let results = results::RunResults::load(&options.results)?;
    let input = check::CheckInput {
        rows: &rows,
        manifest: &manifest,
        live: &extract(&roots)?,
        design_sha256: &design_sha256(&options.docs)?,
        inventory: &tests_index::TestInventory::scan(&options.repo)?,
        results: &results,
        exclusions: &Exclusions::load(&options.docs)?,
    };
    let mut violations = check::check(&input);
    violations.extend(design::problems(&options.docs)?);
    violations.extend(check::check_checkouts(&checkouts(&roots, &manifest)?));
    violations.extend(check::check_run(
        &results,
        &git::head(&options.repo)?,
        git::is_clean(&options.repo)?,
    ));
    print_violations(&violations, rows.len());
    print!("{}", report::categories(&rows, &violations));
    print!("{}", economy::render(&options.repo, &rows, &violations, violations.is_empty())?);
    Ok(violations.is_empty())
}

fn print_violations(violations: &[Violation], rows: usize) {
    let mut kinds: std::collections::BTreeMap<&str, Vec<&Violation>> =
        std::collections::BTreeMap::new();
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

fn import_design(options: &Options) -> Result<()> {
    if options.rest.is_empty() {
        return Err(usage("import-design needs at least one table file"));
    }
    let mut requirements = Vec::new();
    for path in options.rest.iter().map(PathBuf::from) {
        let text = std::fs::read_to_string(&path).map_err(|error| io_error(&path, error))?;
        requirements.extend(design::parse_tables(&path, &text)?);
    }
    requirements.sort_by_key(|item| item.line);
    ledger::write_file(
        &options.docs.join(design::REQUIREMENTS_FILE),
        &design::render(&requirements),
    )?;
    println!("imported {} design requirements", requirements.len());
    Ok(())
}

fn run(args: &[String]) -> Result<bool> {
    let options = options::parse(args)?;
    match options.command.as_str() {
        "library-panics" => quality::library_panics(&options.repo),
        "unsafe-evidence" => quality::unsafe_evidence(&options.repo),
        "loom-evidence" => loom_gate::run(&options.repo),
        "pedantic" => quality::pedantic(&options.repo),
        "public-api" => quality::public_api(&options.repo),
        "dependencies" => quality::dependencies(&options.repo),
        "compatibility-and-dependencies" => quality::compatibility_and_dependencies(&options.repo),
        "mutation-score" => quality::mutation_score(&options.repo),
        "performance-budget" => {
            let [input] = options.results.as_slice() else { return Err(usage("performance-budget needs exactly one --results")); };
            performance_gate::run(&options.repo, input)
        }
        "critical-proofs" => kani_gate::run(&options.repo),
        "test-clauses" => test_stages::run(&options.repo, "clauses"),
        "test-remaining" => test_stages::run(&options.repo, "remaining"),
        "test-docs" => test_stages::run(&options.repo, "docs"),
        "test-properties" => test_stages::run(&options.repo, "properties"),
        "merge-ci" => merge_ci::run(&options.repo),
        "scoped-release" => {
            let [scope] = options.rest.as_slice() else { return Err(usage("scoped-release needs one repository-relative scope file")); };
            scoped_release::evaluate(&options.repo, Path::new(scope), &options.results)
        }
        "scoped-evidence" => {
            let [path] = options.results.as_slice() else { return Err(usage("scoped-evidence needs exactly one --results file")); };
            scoped_evidence::inspect(&options.repo, path)
        },
        "record-scoped-evidence" => {
            let [path] = options.results.as_slice() else { return Err(usage("record-scoped-evidence needs exactly one --results file")); };
            let directory = options.out.as_deref().ok_or_else(|| usage("record-scoped-evidence needs --out directory"))?;
            scoped_evidence::record(&options.repo, path, directory)
        },
        "fuzz-pr" => fuzz::run(&options.repo, fuzz::Campaign::PullRequest),
        "fuzz-touched" => fuzz::run(&options.repo, fuzz::Campaign::Touched),
        "fuzz-nightly" => fuzz::run(&options.repo, fuzz::Campaign::Nightly),
        "generate" => generate(&options).map(|()| true),
        "check" => run_check(&options),
        "report" => {
            print!("{}", report::render(&ledger::load(&options.docs)?));
            Ok(true)
        }
        "import-design" => import_design(&options).map(|()| true),
        "record" => {
            let out = options
                .out
                .as_deref()
                .ok_or_else(|| usage("record needs --out"))?;
            record::record(&options.repo, out, &options.rest).map(|()| true)
        }
        other => Err(usage(&format!("unknown command '{other}'"))),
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
