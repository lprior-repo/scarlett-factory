//! What a candidate patch may change.
//!
//! The server and the independent verifier both apply these rules. Test
//! evidence means nothing if the candidate can decide how tests are built or
//! run, so every file that does is fixed at the trusted base.
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

/// Protected with everything below them, at any depth.
const PROTECTED_DIRECTORIES: [&str; 2] = [".cargo", "tests"];
/// Protected at any depth.
const PROTECTED_FILES: [&str; 7] = [
    "cargo.toml",
    "cargo.lock",
    "build.rs",
    "rust-toolchain",
    "rust-toolchain.toml",
    // Can rewrite protected files while Git checks them out.
    ".gitattributes",
    ".scarlett-verification-policy.json",
];
const MAX_INPUT_BYTES: u64 = 1024 * 1024;

static BUILD_KEY: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"\bbuild["']?\s*=\s*["']([^"']+)["']"#));
static PATH_KEY: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#"\bpath["']?\s*=\s*["']([^"']+)["']"#));
static QUOTED: LazyLock<Result<Regex, regex::Error>> =
    LazyLock::new(|| Regex::new(r#""([^"\n]*)"|'([^'\n]*)'"#));

fn pattern(regex: &'static LazyLock<Result<Regex, regex::Error>>) -> Result<&'static Regex, String> {
    regex
        .as_ref()
        .map_err(|_| "protected path pattern is invalid".to_owned())
}

/// Files whose protection follows from the trusted checkout itself, such as a
/// build script with another name or a script that Cargo's configuration runs.
/// All paths are lowercase, because matching ignores case.
#[derive(Debug, Default)]
pub struct ProtectedInputs {
    files: BTreeSet<String>,
    directories: BTreeSet<String>,
    /// Match at the end of a path: configuration does not say what they are
    /// relative to.
    suffixes: BTreeSet<String>,
}

impl ProtectedInputs {
    /// Reads the manifests and Cargo configuration of a trusted checkout.
    /// `tracked` is the output of `git ls-files -z`.
    pub fn read(checkout: &Path, tracked: &str) -> Result<Self, String> {
        let root = checkout
            .canonicalize()
            .map_err(|_| "trusted checkout is unavailable")?;
        let mut inputs = Self::default();
        for path in tracked.split('\0').filter(|path| !path.is_empty()) {
            if !statically_protected(path) {
                continue;
            }
            let file = root.join(path);
            let metadata = fs::symlink_metadata(&file)
                .map_err(|_| "a protected file is missing from the trusted checkout")?;
            let directory = parent(path);
            if metadata.file_type().is_symlink() {
                // The link is protected, so its target has to be as well.
                let target = fs::read_link(&file)
                    .map_err(|_| "a protected link could not be read from the trusted checkout")?;
                let target = resolve(directory, &target.to_string_lossy());
                inputs.directories.insert(format!("{target}/"));
                inputs.files.insert(target);
            }
            let name = file_name(path).to_lowercase();
            let manifest = name == "cargo.toml";
            let configuration = matches!(name.as_str(), "config" | "config.toml")
                && file_name(directory).eq_ignore_ascii_case(".cargo");
            if !manifest && !configuration {
                continue;
            }
            let Some(file) = file
                .canonicalize()
                .ok()
                .filter(|file| file.starts_with(&root) && file.is_file())
            else {
                continue;
            };
            let length = fs::metadata(&file).map_or(u64::MAX, |metadata| metadata.len());
            if length > MAX_INPUT_BYTES {
                return Err("a manifest or Cargo configuration in the trusted checkout is too large".into());
            }
            let text = fs::read_to_string(&file)
                .map_err(|_| "a manifest or Cargo configuration in the trusted checkout is unreadable")?;
            if manifest {
                inputs.add_manifest(directory, &text)?;
            } else {
                inputs.add_configuration(&text)?;
            }
        }
        Ok(inputs)
    }

    /// Protects renamed build scripts and tests that live outside `tests/`.
    fn add_manifest(&mut self, package: &str, text: &str) -> Result<(), String> {
        let mut section = String::new();
        for line in text.lines().map(str::trim) {
            if let Some(header) = line.strip_prefix('[') {
                let header = header.trim_start_matches(['[', ' ']);
                let name = header.split(']').next().unwrap_or(header);
                section = name.trim().to_ascii_lowercase();
            }
            let tests = matches!(section.as_str(), "" | "test" | "bench");
            let keys = [
                Some(pattern(&BUILD_KEY)?),
                tests.then_some(pattern(&PATH_KEY)?),
            ];
            for captures in keys.into_iter().flatten().flat_map(|key| key.captures_iter(line)) {
                let Some(value) = captures.get(1) else {
                    continue;
                };
                let path = resolve(package, value.as_str());
                // A script in its own directory usually has modules beside it.
                let directory = parent(&path);
                let package = package.to_lowercase();
                let shared = directory == package || under_source(&package, directory);
                if !shared {
                    self.directories.insert(format!("{directory}/"));
                }
                self.files.insert(path);
            }
        }
        Ok(())
    }

    /// Protects every file the configuration names, for example the script of
    /// a `runner` or `linker`.
    fn add_configuration(&mut self, text: &str) -> Result<(), String> {
        for captures in pattern(&QUOTED)?.captures_iter(text) {
            let Some(value) = captures.get(1).or_else(|| captures.get(2)) else {
                continue;
            };
            for word in value.as_str().split_whitespace() {
                let word = resolve("", word);
                if !word.is_empty() {
                    self.suffixes.insert(word);
                }
            }
        }
        Ok(())
    }

    fn covers(&self, path: &str) -> bool {
        let lower = path.to_lowercase();
        statically_protected(path)
            || self.files.contains(&lower)
            || self
                .directories
                .iter()
                .any(|directory| lower.starts_with(directory))
            || self.suffixes.iter().any(|suffix| {
                lower
                    .strip_suffix(suffix.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.ends_with('/'))
            })
    }

    /// Accepts `git diff --raw -z` output only when it edits the content of
    /// tracked regular files that do not control how tests are built or run.
    pub fn check(&self, raw: &str) -> Result<(), String> {
        for path in super::validate_staged_edits(raw)? {
            if self.covers(path) {
                return Err(format!(
                    "patch may not change {path:?}: it controls how the candidate is built or tested"
                ));
            }
        }
        Ok(())
    }
}

fn statically_protected(path: &str) -> bool {
    let lower = path.to_lowercase();
    PROTECTED_FILES.contains(&file_name(&lower))
        || lower
            .split('/')
            .any(|part| PROTECTED_DIRECTORIES.contains(&part))
}

fn under_source(package: &str, directory: &str) -> bool {
    let source = resolve(package, "src");
    directory == source || directory.starts_with(&format!("{source}/"))
}

fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

/// Joins and normalises two repository paths, in lowercase.
fn resolve(directory: &str, path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in directory.split('/').chain(path.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/").to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn edit(path: &str) -> String {
        format!(":100644 100644 aaaaaaa bbbbbbb M\0{path}\0")
    }

    #[test]
    fn build_and_test_controls_are_protected_at_any_depth_and_case() {
        let inputs = ProtectedInputs::default();
        for path in [
            ".cargo/config.toml",
            ".cargo/config",
            "crates/a/.cargo/extra/runner.sh",
            ".CARGO/Config.toml",
            "Cargo.toml",
            "crates/a/cargo.TOML",
            "Cargo.lock",
            "build.rs",
            "crates/a/Build.rs",
            "rust-toolchain",
            "crates/a/rust-toolchain.toml",
            "tests/pair.rs",
            "crates/a/Tests/common/mod.rs",
            "src/.gitattributes",
            ".scarlett-verification-policy.json",
        ] {
            assert!(inputs.check(&edit(path)).is_err(), "{path}");
        }
        for path in [
            "src/lib.rs",
            "src/build/mod.rs",
            "src/tests.rs",
            "rustfmt.toml",
            "clippy.toml",
            "docs/cargo.md",
        ] {
            assert_eq!(inputs.check(&edit(path)), Ok(()), "{path}");
        }
        // One protected file is enough, wherever it stands in the patch.
        assert!(inputs.check(&format!("{}{}", edit("src/lib.rs"), edit("build.rs"))).is_err());
    }

    #[test]
    fn additions_renames_links_and_mode_changes_are_refused() {
        let inputs = ProtectedInputs::default();
        for raw in [
            ":000000 100644 0000000 bbbbbbb A\0src/new.rs\0",
            ":100644 000000 aaaaaaa 0000000 D\0src/gone.rs\0",
            ":100644 100644 aaaaaaa bbbbbbb R100\0src/a.rs\0build.rs\0",
            ":100644 120000 aaaaaaa bbbbbbb T\0src/lib.rs\0",
            ":120000 120000 aaaaaaa bbbbbbb M\0src/link\0",
            ":100644 100755 aaaaaaa bbbbbbb M\0src/lib.rs\0",
            "",
        ] {
            assert!(inputs.check(raw).is_err(), "{raw:?}");
        }
    }

    #[test]
    fn files_named_by_the_trusted_checkout_are_protected() -> TestResult {
        let root = tempfile::tempdir()?;
        let write = |path: &str, text: &str| {
            let path = root.path().join(path);
            path.parent().map(fs::create_dir_all).transpose()?;
            fs::write(path, text)
        };
        write(
            "app/Cargo.toml",
            "[package]\nname = \"app\"\nreadme = \"README.md\"\nbuild = \"tool/main.rs\"\n\n[lib]\npath = \"lib/core.rs\"\n\n[[ test ]] # other place\nname = \"spec\"\npath = \"spec/all.rs\"\n\n[dependencies]\nother = { path = \"../other\" }\n",
        )?;
        write("other/Cargo.toml", "package.build = 'src/generate.rs'\n")?;
        write(
            ".cargo/config.toml",
            "[target.'cfg(all())']\nrunner = [\"/usr/bin/env\", './ci/run.sh']\nlinker = \"ci/link.sh\"\n",
        )?;
        std::os::unix::fs::symlink("../shared/cases", root.path().join("app/tests"))?;
        let tracked = "app/Cargo.toml\0other/Cargo.toml\0.cargo/config.toml\0app/tests\0app/README.md\0";
        let inputs = ProtectedInputs::read(root.path(), tracked)?;
        for path in [
            "app/tool/main.rs",
            "app/tool/helper.rs",
            "app/spec/all.rs",
            "app/spec/cases/one.rs",
            "other/src/generate.rs",
            "ci/run.sh",
            "ci/link.sh",
            "CI/Run.sh",
            "shared/cases/one.rs",
        ] {
            assert!(inputs.check(&edit(path)).is_err(), "{path}");
        }
        for path in [
            "app/lib/core.rs",
            "app/README.md",
            "app/src/lib.rs",
            "other/src/lib.rs",
            "ci/other.sh",
        ] {
            assert_eq!(inputs.check(&edit(path)), Ok(()), "{path}");
        }
        Ok(())
    }

    #[test]
    fn a_checkout_that_cannot_be_read_is_an_error() -> TestResult {
        let root = tempfile::tempdir()?;
        assert!(ProtectedInputs::read(root.path(), "Cargo.toml\0").is_err());
        fs::write(root.path().join("Cargo.toml"), vec![b'#'; 1024 * 1024 + 1])?;
        assert!(ProtectedInputs::read(root.path(), "Cargo.toml\0").is_err());
        Ok(())
    }
}
