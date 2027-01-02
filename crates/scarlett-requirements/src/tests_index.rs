use crate::error::{Result, io_error};
use crate::text::{before, file_name, is_extension, list_dir, strip_or_same};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Default)]
pub struct TestInventory {
    crates: HashMap<String, HashSet<String>>,
}

pub fn test_names(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut armed = false;
    for line in source.lines().map(str::trim) {
        if line.starts_with("#[") {
            armed = armed || (line.contains("test") && !line.starts_with("#[cfg"));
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
        for krate in list_dir(&repo.join("crates"))?
            .into_iter()
            .filter(|path| path.is_dir())
        {
            inventory.add_crate(&krate)?;
        }
        Ok(inventory)
    }

    fn add_crate(&mut self, krate: &Path) -> Result<()> {
        let names = self.crates.entry(file_name(krate)).or_default();
        names.extend(names_in(&krate.join("src"))?);
        names.extend(names_in(&krate.join("tests"))?);
        Ok(())
    }

    #[cfg(test)]
    pub fn add(&mut self, krate: &str, name: &str) {
        self.crates
            .entry(krate.to_string())
            .or_default()
            .insert(name.to_string());
    }

    pub fn contains(&self, id: &str) -> bool {
        let Some((binary, path)) = id.split_once('$') else {
            return false;
        };
        let name = path.rsplit("::").next();
        self.crates
            .get(before(binary, "::"))
            .is_some_and(|names| name.is_some_and(|name| names.contains(name)))
    }
}

#[cfg(test)]
mod tests {
    use super::{TestInventory, test_names};

    #[test]
    fn finds_functions_after_test_attributes_only() {
        let source = "#[test]\nfn one() {}\nfn helper() {}\n#[tokio::test(flavor = \"x\")]\n#[allow(a)]\nasync fn two() {}\n#[derive(X)]\nstruct S;\nfn three() {}\n";
        assert_eq!(test_names(source), vec!["one", "two"]);
    }

    #[test]
    fn inventory_matches_binary_and_last_segment() {
        let mut inventory = TestInventory::default();
        inventory.add("scarlett-flow", "a");
        assert!(inventory.contains("scarlett-flow::scarlett_flow$m::tests::a"));
        assert!(!inventory.contains("other::other$a"));
        assert!(!inventory.contains("scarlett-flow::scarlett_flow$m::b"));
        assert!(!inventory.contains("a"));
    }
}
