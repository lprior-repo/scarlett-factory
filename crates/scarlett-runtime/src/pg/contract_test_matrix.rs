use std::collections::{BTreeMap, BTreeSet};

#[path = "contract_function_links.rs"]
mod function_links;

const MAX_SOURCE: usize = 256 * 1024;
const MAX_DEPTH: usize = 16;
const MAX_TESTS: usize = 1024;

type TestMatrix = BTreeMap<String, (u32, TestKind)>;

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum TestKind {
    Example,
    Property,
}

fn test_identity(name: &str) -> Option<(u32, TestKind)> {
    let (number, suffix) = name.strip_prefix("spec_")?.split_once('_')?;
    if number.len() != 3 || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let clause = number.parse::<u32>().ok().filter(|n| (1..=256).contains(n))?;
    let (kind, label) = suffix.split_once('_')?;
    if label.is_empty() {
        return None;
    }
    let kind = match kind {
        "example" => TestKind::Example,
        "property" => TestKind::Property,
        _ => return None,
    };
    Some((clause, kind))
}

fn visit(items: &[syn::Item], prefix: &str, depth: usize, tests: &mut TestMatrix) -> Result<(), String> {
    if depth > MAX_DEPTH {
        return Err("contract acceptance test module nesting exceeds limit".into());
    }
    for item in items {
        match item {
            syn::Item::Mod(module) => {
                if let Some((_, body)) = &module.content {
                    visit(body, &format!("{prefix}{}::", module.ident), depth + 1, tests)?;
                } else {
                    return Err("contract test modules must be inline".into());
                }
            }
            syn::Item::Fn(function) => {
                let name = function.sig.ident.to_string();
                let is_test = function.attrs.iter().any(|attr| attr.path().is_ident("test"));
                if !is_test && !name.starts_with("spec_") {
                    continue;
                }
                if !is_test || function.attrs.iter().any(|attr| attr.path().is_ident("ignore")) {
                    return Err(format!("contract test {name} must be an enabled #[test]"));
                }
                let identity = test_identity(&name).ok_or_else(|| format!("unlinked contract test {name}: expected spec_NNN_example_* or spec_NNN_property_*"))?;
                if tests.len() >= MAX_TESTS || tests.insert(format!("{prefix}{name}"), identity).is_some() {
                    return Err(format!("duplicate or excessive contract test {name}"));
                }
            }
            syn::Item::Macro(mac) if !mac.mac.path.is_ident("macro_rules") => {
                return Err("use named #[test] functions for contract test evidence".into());
            }
            _ => {}
        }
    }
    Ok(())
}

fn matrix(source: &[u8]) -> Result<TestMatrix, String> {
    if source.len() > MAX_SOURCE {
        return Err("contract acceptance test exceeds source limit".into());
    }
    let source = std::str::from_utf8(source).map_err(|_| "contract acceptance test must be UTF-8")?;
    let file = syn::parse_file(source).map_err(|_| "contract acceptance test must be valid Rust")?;
    let mut tests = TestMatrix::new();
    visit(&file.items, "", 0, &mut tests)?;
    Ok(tests)
}

pub fn validate_test_matrix(source: &[u8], clause_count: usize) -> Result<(), String> {
    let tests = matrix(source)?;
    let mut coverage = BTreeSet::new();
    for (name, &(clause, kind)) in &tests {
        if clause as usize > clause_count {
            return Err(format!("contract test {name} names undeclared clause {clause:03}"));
        }
        coverage.insert((clause as usize, kind));
    }
    for clause in 1..=clause_count {
        if !coverage.contains(&(clause, TestKind::Example)) || !coverage.contains(&(clause, TestKind::Property)) {
            return Err(format!("clause {clause:03} requires both an example and a property test"));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(crate) fn passing_matrix(source: &[u8], stdout: &str, package: &str) -> Result<serde_json::Value, String> {
    let tests = matrix(source)?;
    let mut names = BTreeSet::new();
    for line in stdout.lines().map(str::trim) {
        if let Some(name) = line.strip_prefix("test ").and_then(|s| s.strip_suffix(" ... ok")) {
            let name = name.strip_suffix(" - should panic").map_or(name, |s| s);
            if !tests.contains_key(name) || !names.insert(name) {
                return Err("unexpected or repeated contract harness result".into());
            }
        }
    }
    if names.len() != tests.len() || tests.is_empty() {
        return Err("the contract harness did not run exactly the locked tests".into());
    }
    linked(source, Some(package), tests)
}

fn linked(source: &[u8], package: Option<&str>, tests: TestMatrix) -> Result<serde_json::Value, String> {
    let mut links = function_links::functions(source, package)?;
    let mut clauses = BTreeMap::<u32, Vec<serde_json::Value>>::new();
    for (name, (clause, kind)) in tests {
        let functions = links.remove(&name).ok_or("missing production function link")?;
        let kind = match kind { TestKind::Example => "example", TestKind::Property => "property" };
        clauses.entry(clause).or_default().push(serde_json::json!({"test":name,"kind":kind,"functions":functions}));
    }
    Ok(serde_json::json!(clauses))
}

pub(super) fn declared(source: &[u8]) -> Result<serde_json::Value, String> {
    linked(source, None, matrix(source)?)
}

pub(crate) fn verify_matrix(draft: &serde_json::Value, receipt: &serde_json::Value) -> Result<(), String> {
    let source = draft["acceptance_test"].as_str().ok_or("Locked acceptance test is missing")?.as_bytes();
    let clauses = draft["contract"]["clauses"].as_array().ok_or("Missing locked clauses")?;
    if !(1..=256).contains(&clauses.len()) {
        return Err("Invalid number of locked clauses".into());
    }
    validate_test_matrix(source, clauses.len())?;
    let package = receipt["package"].as_str().ok_or("Missing verification package")?;
    let digest = blake3::hash(source).to_hex();
    let key = format!("contract:{digest}");
    let target = digest.as_str().get(..60).ok_or("Invalid contract digest")?;
    let rows = receipt["contract_tests"].as_array().ok_or("Missing locked test matrix")?;
    let [row] = rows.as_slice() else { return Err("Expected one locked test matrix".into()); };
    if receipt["clause_evidence"][&key] != "tested" || row["contract"] != key
        || row["harness"] != format!("ctr_{target}")
        || row["clauses"] != linked(source, Some(package), matrix(source)?)?
    {
        return Err("Verification receipt does not cover the approved contract".into());
    }
    Ok(())
}
