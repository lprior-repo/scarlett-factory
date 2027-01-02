use crate::error::{ParityError, Result};
use crate::extract::SourceRoots;
use crate::extract::registry::REGISTRY_FILE;
use std::path::PathBuf;

const USAGE: &str = "scarlett-parity generate|check|report|import-design|record
  generate --fabro-src DIR --mastra-src DIR [--registry FILE]
  check --fabro-src DIR --mastra-src DIR --results FILE... [--registry FILE]
  report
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
    fabro: Option<PathBuf>,
    mastra: Option<PathBuf>,
}

pub fn usage(reason: &str) -> ParityError {
    ParityError::Usage(format!("{reason}\n{USAGE}"))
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
            "--fabro-src" => options.fabro = Some(value),
            "--mastra-src" => options.mastra = Some(value),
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
        let (Some(fabro), Some(mastra)) = (&self.fabro, &self.mastra) else {
            return Err(usage(
                "the pinned sources are required: --fabro-src and --mastra-src",
            ));
        };
        Ok(SourceRoots {
            fabro,
            mastra,
            docs: &self.docs,
            registry: &self.registry,
        })
    }
}
