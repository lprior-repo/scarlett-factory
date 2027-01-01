use crate::error::{ParityError, Result, io_error};
use std::collections::{HashMap, HashSet};
use crate::text::{file_name, file_stem, is_extension, list_dir, strip_or_same};
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct TestInventory {
    binaries: HashMap<String, HashSet<String>>,
}

#[derive(Debug, Default)]
pub struct PassedTests {
    ids: HashSet<String>,
}

pub fn test_names(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut armed = false;
    for line in source.lines().map(str::trim) {
        if line.starts_with("#[") {
            armed = armed || line.contains("test");
            continue;
        }
        if line.is_empty() {
            continue;
        }
        if armed && let Some(name) = fn_name(line) {
            names.push(name);
        }
        armed = false;
    }
    names
}

fn fn_name(line: &str) -> Option<String> {
    let mut rest = line;
    for prefix in ["pub(crate) ", "pub ", "async ", "unsafe "] {
        rest = strip_or_same(rest, prefix);
    }
    let after = rest.strip_prefix("fn ")?;
    let end = after.find(|c: char| !(c.is_alphanumeric() || c == '_'))?;
    after.get(..end).map(str::to_string)
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }
    for path in list_dir(dir)? {
        if path.is_dir() {
            rust_files(&path, out)?;
        } else if is_extension(&path, "rs") {
            out.push(path);
        }
    }
    Ok(())
}

fn names_in(dir: &Path) -> Result<HashSet<String>> {
    let mut files = Vec::new();
    rust_files(dir, &mut files)?;
    let mut names = HashSet::new();
    for file in files {
        let text = std::fs::read_to_string(&file).map_err(|error| io_error(&file, error))?;
        names.extend(test_names(&text));
    }
    Ok(names)
}

impl TestInventory {
    pub fn scan(repo: &Path) -> Result<TestInventory> {
        let mut inventory = TestInventory::default();
        for krate in list_dir(&repo.join("crates"))?.into_iter().filter(|path| path.is_dir()) {
            inventory.add_crate(&krate)?;
        }
        Ok(inventory)
    }

    fn add_crate(&mut self, krate: &Path) -> Result<()> {
        let name = file_name(krate).replace('-', "_");
        self.binaries.entry(name).or_default().extend(names_in(&krate.join("src"))?);
        let tests_dir = krate.join("tests");
        if !tests_dir.is_dir() {
            return Ok(());
        }
        for path in list_dir(&tests_dir)? {
            let names = if path.is_dir() { names_in(&path)? } else { names_in_file(&path)? };
            self.binaries.entry(file_stem(&path)).or_default().extend(names);
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn add(&mut self, binary: &str, name: &str) {
        self.binaries.entry(binary.to_string()).or_default().insert(name.to_string());
    }

    pub fn contains(&self, id: &str) -> bool {
        let (Some((binary, _)), Some((_, name))) = (id.split_once("::"), id.rsplit_once("::")) else { return false };
        self.binaries.get(binary).is_some_and(|names| names.contains(name))
    }
}

fn names_in_file(path: &Path) -> Result<HashSet<String>> {
    if !is_extension(path, "rs") {
        return Ok(HashSet::new());
    }
    let text = std::fs::read_to_string(path).map_err(|error| io_error(path, error))?;
    Ok(test_names(&text).into_iter().collect())
}

fn binary_of(line: &str) -> Option<String> {
    let inner = line.trim().strip_prefix("Running ")?;
    let path = inner.rsplit_once('(')?.1.strip_suffix(')')?;
    let file = path.rsplit('/').next()?;
    let (name, hash) = file.rsplit_once('-')?;
    hash.chars().all(|c| c.is_ascii_hexdigit()).then(|| name.to_string())
}

impl PassedTests {
    pub fn parse(path: &Path, text: &str) -> Result<PassedTests> {
        let mut ids = HashSet::new();
        let mut binary: Option<String> = None;
        for line in text.lines() {
            if line.trim_start().starts_with("Running ") {
                binary = binary_of(line);
            } else if line.trim_start().starts_with("Doc-tests ") {
                binary = None;
            } else if let Some(name) = line.strip_prefix("test ").and_then(|rest| rest.strip_suffix(" ... ok"))
                && let Some(binary) = &binary
            {
                ids.insert(format!("{binary}::{name}"));
            }
        }
        if ids.is_empty() {
            return Err(ParityError::Passed {
                path: path.to_path_buf(),
                reason: "no passed tests found; expected cargo test output with Running lines".to_string(),
            });
        }
        Ok(PassedTests { ids })
    }

    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }
}

#[cfg(test)]
mod tests {
    use super::{PassedTests, TestInventory, test_names};
    use std::path::Path;

    #[test]
    fn finds_functions_after_test_attributes_only() {
        let source = "#[test]\nfn one() {}\nfn helper() {}\n#[tokio::test(flavor = \"x\")]\n#[allow(a)]\nasync fn two() {}\n#[derive(X)]\nstruct S;\nfn three() {}\n";
        assert_eq!(test_names(source), vec!["one", "two"]);
    }

    #[test]
    fn passed_ids_are_prefixed_with_binary_and_skip_failures() {
        let text = "     Running unittests src/lib.rs (target/debug/deps/scarlett_flow-1a2b3c)\ntest m::tests::a ... ok\ntest m::tests::b ... FAILED\ntest m::tests::c ... ignored\n     Running tests/wf.rs (target/debug/deps/wf-99ff)\ntest d ... ok\n   Doc-tests scarlett_flow\ntest src/lib.rs - x (line 1) ... ok\n";
        let passed = PassedTests::parse(Path::new("p"), text);
        let passed = passed.ok();
        assert_eq!(passed.as_ref().map(|p| p.contains("scarlett_flow::m::tests::a")), Some(true));
        assert_eq!(passed.as_ref().map(|p| p.contains("scarlett_flow::m::tests::b")), Some(false));
        assert_eq!(passed.as_ref().map(|p| p.contains("scarlett_flow::m::tests::c")), Some(false));
        assert_eq!(passed.as_ref().map(|p| p.contains("wf::d")), Some(true));
    }

    #[test]
    fn inventory_matches_binary_and_last_segment() {
        let mut inventory = TestInventory::default();
        inventory.add("scarlett_flow", "a");
        assert!(inventory.contains("scarlett_flow::m::tests::a"));
        assert!(!inventory.contains("other::a"));
        assert!(!inventory.contains("scarlett_flow::m::b"));
        assert!(!inventory.contains("a"));
    }
}
