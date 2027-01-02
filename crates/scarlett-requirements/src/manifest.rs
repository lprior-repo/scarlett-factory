use crate::error::{RequirementError, Result, io_error};
use crate::source::{SOURCES, Source};
use crate::text::count_in;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const MANIFEST_FILE: &str = "requirements/sources.txt";

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Manifest {
    pub run_api_pin: String,
    pub agent_api_pin: String,
    pub design_sha256: String,
    pub counts: BTreeMap<Source, usize>,
}

pub fn manifest_path(docs: &Path) -> PathBuf {
    docs.join(MANIFEST_FILE)
}

impl Manifest {
    pub fn render(&self) -> String {
        let mut lines = vec![
            format!("pin run_api {}", self.run_api_pin),
            format!("pin agent_api {}", self.agent_api_pin),
            format!("design-sha256 {}", self.design_sha256),
        ];
        for source in SOURCES {
            lines.push(format!(
                "count {} {}",
                source.name(),
                count_in(&self.counts, &source)
            ));
        }
        lines.join("\n") + "\n"
    }

    pub fn parse(path: &Path, text: &str) -> Result<Manifest> {
        let fail = |reason: String| RequirementError::Manifest {
            path: path.to_path_buf(),
            reason,
        };
        let mut manifest = Manifest::default();
        for (index, line) in text
            .lines()
            .enumerate()
            .filter(|(_, line)| !line.trim().is_empty())
        {
            let words: Vec<&str> = line.split_whitespace().collect();
            match words.as_slice() {
                ["pin", "run_api", sha] => manifest.run_api_pin = sha.to_string(),
                ["pin", "agent_api", sha] => manifest.agent_api_pin = sha.to_string(),
                ["design-sha256", sha] => manifest.design_sha256 = sha.to_string(),
                ["count", name, number] => {
                    let source = Source::parse(name).ok_or_else(|| {
                        fail(format!("line {}: unknown source '{name}'", index + 1))
                    })?;
                    let count = number
                        .parse()
                        .map_err(|_| fail(format!("line {}: bad count '{number}'", index + 1)))?;
                    manifest.counts.insert(source, count);
                }
                _ => return Err(fail(format!("line {}: unrecognised '{line}'", index + 1))),
            }
        }
        for source in SOURCES {
            if !manifest.counts.contains_key(&source) {
                return Err(fail(format!("no count for {}", source.name())));
            }
        }
        Ok(manifest)
    }

    pub fn load_optional(docs: &Path) -> Result<Option<Manifest>> {
        if manifest_path(docs).is_file() {
            Manifest::load(docs).map(Some)
        } else {
            Ok(None)
        }
    }

    pub fn load(docs: &Path) -> Result<Manifest> {
        let path = manifest_path(docs);
        let text = std::fs::read_to_string(&path).map_err(|error| io_error(&path, error))?;
        Manifest::parse(&path, &text)
    }
}

#[cfg(test)]
mod tests {
    use super::Manifest;
    use std::path::Path;

    #[test]
    fn render_then_parse_round_trips() {
        let mut manifest = Manifest {
            run_api_pin: "a".into(),
            agent_api_pin: "b".into(),
            design_sha256: "c".into(),
            ..Manifest::default()
        };
        for source in crate::source::SOURCES {
            manifest.counts.insert(source, 3);
        }
        let parsed = Manifest::parse(Path::new("m"), &manifest.render());
        assert_eq!(parsed.ok(), Some(manifest));
    }

    #[test]
    fn missing_source_count_is_rejected() {
        assert!(Manifest::parse(Path::new("m"), "count run-api-api 1\n").is_err());
    }
}
