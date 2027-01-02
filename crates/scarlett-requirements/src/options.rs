use crate::error::{RequirementError, Result};
use crate::extract::SourceRoots;
use crate::extract::registry::REGISTRY_FILE;
use std::path::PathBuf;

const USAGE: &str = "scarlett-requirements generate|check|report|import-design|record
  library-panics | unsafe-evidence | loom-evidence | pedantic | public-api | dependencies | compatibility-and-dependencies
  mutation-score | performance-budget --results FILE | fuzz-pr | fuzz-touched | fuzz-nightly | merge-ci
  test-clauses | test-remaining | test-docs | test-properties | critical-proofs
  generate --run-api-src DIR --agent-api-src DIR [--registry FILE]
  check --run-api-src DIR --agent-api-src DIR --results FILE... [--registry FILE]
  report
  scoped-evidence --results FILE
  scoped-release SCOPE.json --results FILE...
  record-scoped-evidence --results FILE --out DIRECTORY
  import-design TABLE.md...
  record --out FILE -- cargo nextest run --message-format libtest-json-plus ...
common: [--repo DIR] [--docs DIR]";

#[derive(Debug, Default)]
pub struct Options {
    pub command: String,
    pub repo: PathBuf,
    pub docs: PathBuf,
    pub results: Vec<PathBuf>,
    pub out: Option<PathBuf>,
    pub rest: Vec<String>,
    registry: PathBuf,
    run_api: Option<PathBuf>,
    agent_api: Option<PathBuf>,
}

pub fn usage(reason: &str) -> RequirementError {
    RequirementError::Usage(format!("{reason}\n{USAGE}"))
}

pub fn parse(args: &[String]) -> Result<Options> {
    let (command, args) = args.split_first().ok_or_else(|| usage("no command"))?;
    let mut options = Options {
        command: command.to_string(),
        repo: PathBuf::from("."),
        ..Options::default()
    };
    let (mut docs, mut registry) = (None, None);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--" {
            options.rest.extend(args.by_ref().cloned());
            break;
        }
        if !arg.starts_with("--") {
            options.rest.push(arg.to_string());
            continue;
        }
        let value = PathBuf::from(
            args.next()
                .ok_or_else(|| usage(&format!("{arg} needs a value")))?,
        );
        match arg.as_str() {
            "--repo" => options.repo = value,
            "--docs" => docs = Some(value),
            "--registry" => registry = Some(value),
            "--run-api-src" => options.run_api = Some(value),
            "--agent-api-src" => options.agent_api = Some(value),
            "--results" => options.results.push(value),
            "--out" => options.out = Some(value),
            _ => return Err(usage(&format!("unknown option {arg}"))),
        }
    }
    options.docs = docs.unwrap_or_else(|| options.repo.join("docs"));
    options.registry = registry.unwrap_or_else(|| options.repo.join(REGISTRY_FILE));
    Ok(options)
}

impl Options {
    pub fn roots(&self) -> Result<SourceRoots<'_>> {
        let (Some(run_api), Some(agent_api)) = (&self.run_api, &self.agent_api) else {
            return Err(usage(
                "the pinned sources are required: --run-api-src and --agent-api-src",
            ));
        };
        Ok(SourceRoots {
            run_api,
            agent_api,
            docs: &self.docs,
            registry: &self.registry,
        })
    }
}
