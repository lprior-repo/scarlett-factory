//! What a candidate patch may change.
//!
//! Test evidence means nothing if the candidate can decide how it is built or
//! tested. Naming every file that does so is hopeless, so the rule is the other
//! way round: a patch may touch only what the operator of the independent
//! verifier allows, and never the files and packages that act at build time.
//!
//! The verifier's decision counts. The server applies the same rules, as far as
//! it knows them, so that an agent hears about a problem early.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const POLICY_FILE: &str = ".scarlett-verification-policy.json";
const SHOWN_PATH_CHARS: usize = 160;

/// A repository path with `*` inside a name and `**` for any directories.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Pattern(Vec<String>);

impl Pattern {
    fn parse(text: &str) -> Result<Self, String> {
        let segments: Vec<_> = text.split('/').map(str::to_owned).collect();
        let valid = segments.iter().all(|segment| {
            !matches!(segment.as_str(), "" | "." | "..")
                && (segment == "**" || !segment.contains("**"))
                && !segment.contains(['?', '[', ']', '{', '}', '!', '\\'])
                && !segment.chars().any(char::is_control)
        });
        if !valid {
            return Err(format!(
                "{text:?} is not a usable path pattern; write a path from the repository root with * and ** only"
            ));
        }
        Ok(Self(segments))
    }

    fn matches(&self, path: &str) -> bool {
        let path: Vec<_> = path.split('/').collect();
        matches_segments(&self.0, &path)
    }
}

fn matches_segments(pattern: &[String], path: &[&str]) -> bool {
    let Some((first, rest)) = pattern.split_first() else {
        return path.is_empty();
    };
    if first == "**" {
        return (0..=path.len())
            .any(|skipped| path.get(skipped..).is_some_and(|path| matches_segments(rest, path)));
    }
    path.split_first()
        .is_some_and(|(name, path)| matches_name(first, name) && matches_segments(rest, path))
}

fn matches_name(pattern: &str, name: &str) -> bool {
    let Some((prefix, rest)) = pattern.split_once('*') else {
        return pattern == name;
    };
    let Some(name) = name.strip_prefix(prefix) else {
        return false;
    };
    name.char_indices()
        .map(|(index, _)| index)
        .chain([name.len()])
        .any(|index| name.get(index..).is_some_and(|name| matches_name(rest, name)))
}

/// Checks an operator's list when the policy is loaded.
pub fn validate_patterns(patterns: &[String]) -> Result<(), String> {
    if patterns.is_empty() {
        return Err("editable must name at least one path; leave it out for the default".into());
    }
    patterns.iter().try_for_each(|pattern| Pattern::parse(pattern).map(|_| ()))
}

/// Paths that no policy can open. Compared in lowercase.
#[derive(Clone, Debug, Default)]
pub struct FixedPaths {
    package_roots: BTreeSet<String>,
    files: BTreeSet<String>,
    directories: BTreeSet<String>,
    links: Vec<String>,
}

impl FixedPaths {
    /// `listing` is the output of `git ls-files -s -z` for the trusted base.
    pub fn read(checkout: &Path, listing: &str) -> Result<Self, String> {
        let root = canonical(checkout)?;
        let mut fixed = Self::default();
        for entry in listing.split('\0').filter(|entry| !entry.is_empty()) {
            let (attributes, path) = entry
                .split_once('\t')
                .ok_or("Git listed an unexpected entry in the trusted checkout")?;
            if file_name(path).eq_ignore_ascii_case("cargo.toml") {
                fixed.package_roots.insert(parent(path).to_lowercase());
            }
            if attributes.starts_with("120000 ") {
                fixed.links.push(path.to_owned());
            }
        }
        fixed.follow_links(&root);
        Ok(fixed)
    }

    /// A link that is fixed, or part of a test, fixes what it leads to.
    fn follow_links(&mut self, root: &Path) {
        for link in self.links.clone() {
            let test = link.to_lowercase().split('/').any(|part| part == "tests");
            if !test && self.reason(&link).is_none() {
                continue;
            }
            self.fix_target(root, &link);
        }
    }

    fn fix_target(&mut self, root: &Path, link: &str) {
        let Ok(target) = root.join(link).canonicalize() else {
            return;
        };
        if let Some(path) = relative(root, &target) {
            if target.is_dir() {
                self.directories.insert(path);
            } else {
                self.files.insert(path);
            }
        }
    }

    fn reason(&self, path: &str) -> Option<&'static str> {
        let path = path.to_lowercase();
        let name = file_name(&path);
        if path.split('/').any(|part| part == ".cargo") {
            Some("configures Cargo")
        } else if matches!(name, "cargo.toml" | "cargo.lock") {
            Some("is a Cargo manifest or lockfile")
        } else if name.starts_with("rust-toolchain") {
            Some("selects the toolchain")
        } else if name == POLICY_FILE {
            Some("is the verification policy of the repository")
        } else if name == ".gitattributes" {
            Some("changes how Git checks files out")
        } else if name == "build.rs" && self.package_roots.contains(parent(&path)) {
            Some("is a build script")
        } else if self.files.contains(&path)
            || self.directories.iter().any(|directory| is_within(&path, directory))
        {
            Some("is used by a build script, a build-time package or a protected link")
        } else {
            None
        }
    }

    /// Applies only the rules that hold for every policy.
    pub fn check(&self, raw: &str) -> Result<(), String> {
        for path in changed_files(raw)? {
            if let Some(reason) = self.reason(path) {
                return Err(never_allowed(path, reason));
            }
        }
        Ok(())
    }
}

/// The packages of the trusted base and how they depend on each other.
pub struct TrustedBuild {
    root: PathBuf,
    fixed: FixedPaths,
    packages: BTreeMap<String, Package>,
    dependencies: BTreeMap<String, Vec<Dependency>>,
}

struct Package {
    name: String,
    member: bool,
    /// Directory in the repository, in lowercase. Absent for outside packages.
    directory: Option<String>,
    /// The same directory with its case kept, for patterns.
    location: Option<String>,
    macros: bool,
    /// Directories of targets that lie outside `directory`.
    elsewhere: Vec<String>,
}

struct Dependency {
    package: String,
    build: bool,
    normal: bool,
}

impl TrustedBuild {
    /// Asks Cargo about the trusted checkout. Cargo runs outside the sandbox,
    /// but only reads manifests: wrappers are off and it stays offline.
    pub fn read(
        checkout: &Path,
        fixed: FixedPaths,
        cargo: &Path,
        rustc: &Path,
        scratch: &Path,
    ) -> Result<Self, String> {
        let root = canonical(checkout)?;
        let home = tempfile::Builder::new()
            .prefix("cargo-metadata-")
            .tempdir_in(scratch)
            .map_err(|_| "could not create a private Cargo home")?;
        if let Some(vendor) =
            std::env::var_os("SCARLETT_CARGO_VENDOR").filter(|value| !value.is_empty())
        {
            let vendor = vendor.to_str().ok_or("SCARLETT_CARGO_VENDOR is not UTF-8")?;
            if vendor.contains(['"', '\\', '\n']) {
                return Err("SCARLETT_CARGO_VENDOR is not a plain path".into());
            }
            fs::write(
                home.path().join("config.toml"),
                format!(
                    "[source.crates-io]\nreplace-with = \"vendored-sources\"\n\n[source.vendored-sources]\ndirectory = \"{vendor}\"\n"
                ),
            )
            .map_err(|_| "could not configure vendored dependencies")?;
        }
        let output = Command::new("/usr/bin/timeout")
            .args(["--kill-after=5s", "60s"])
            .arg(cargo)
            .args(["metadata", "--offline", "--locked", "--all-features"])
            .args(["--format-version", "1", "--manifest-path"])
            .arg(root.join("Cargo.toml"))
            .current_dir(&root)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", home.path())
            .env("CARGO_HOME", home.path())
            .env("CARGO_NET_OFFLINE", "true")
            .env("RUSTC", rustc)
            .env("RUSTC_WRAPPER", "")
            .env("RUSTC_WORKSPACE_WRAPPER", "")
            .output()
            .map_err(|_| "Cargo could not be started to read the trusted packages")?;
        if !output.status.success() {
            let error = String::from_utf8_lossy(&output.stderr);
            let error: String = error.trim().chars().take(600).collect();
            return Err(format!(
                "Cargo could not read the trusted packages offline ({}): {}",
                output.status,
                error.escape_debug()
            ));
        }
        let metadata = serde_json::from_slice(&output.stdout)
            .map_err(|_| "Cargo described the trusted packages in an unknown format")?;
        Self::parse(&root, fixed, &metadata)
    }

    fn parse(root: &Path, mut fixed: FixedPaths, metadata: &Value) -> Result<Self, String> {
        const UNKNOWN: &str = "Cargo described the trusted packages in an unknown format";
        let list = |value: &Value| value.as_array().cloned().ok_or(UNKNOWN);
        let text = |value: &Value| value.as_str().map(str::to_owned).ok_or(UNKNOWN);
        let members = list(&metadata["workspace_members"])?;
        let mut packages = BTreeMap::new();
        for package in list(&metadata["packages"])? {
            let id = text(&package["id"])?;
            let manifest = text(&package["manifest_path"])?;
            let location = Path::new(&manifest).parent().ok_or(UNKNOWN)?;
            let directory = relative(root, location);
            let mut macros = false;
            let mut elsewhere = Vec::new();
            for target in list(&package["targets"])? {
                let source = text(&target["src_path"])?;
                let kinds = list(&target["kind"])?;
                macros |= kinds.iter().any(|kind| kind == "proc-macro");
                let Some(source) = relative(root, Path::new(&source)) else {
                    continue;
                };
                if kinds.iter().any(|kind| kind == "custom-build") {
                    fixed.files.insert(source.clone());
                }
                if directory.as_ref().is_none_or(|directory| !is_within(&source, directory)) {
                    elsewhere.push(parent(&source).to_owned());
                }
            }
            packages.insert(
                id.clone(),
                Package {
                    name: text(&package["name"])?,
                    member: members.iter().any(|member| member.as_str() == Some(&id)),
                    location: location
                        .strip_prefix(root)
                        .ok()
                        .and_then(Path::to_str)
                        .map(str::to_owned),
                    directory,
                    macros,
                    elsewhere,
                },
            );
        }
        let mut dependencies = BTreeMap::new();
        for node in list(&metadata["resolve"]["nodes"])? {
            let mut edges = Vec::new();
            for dependency in list(&node["deps"])? {
                let kinds = list(&dependency["dep_kinds"])?;
                edges.push(Dependency {
                    package: text(&dependency["pkg"])?,
                    build: kinds.iter().any(|kind| kind["kind"] == "build"),
                    normal: kinds.iter().any(|kind| kind["kind"].is_null()),
                });
            }
            dependencies.insert(text(&node["id"])?, edges);
        }
        // Build scripts found just now may be links.
        fixed.follow_links(root);
        Ok(Self {
            root: root.to_owned(),
            fixed,
            packages,
            dependencies,
        })
    }

    /// The rules for verifying `package`. Without `editable`, a candidate may
    /// change the `*.rs` files in the `src` directory of that package.
    pub fn rules(&self, package: &str, editable: &[String]) -> Result<EditRules, String> {
        let mut found = self
            .packages
            .iter()
            .filter(|(_, candidate)| candidate.member && candidate.name == package);
        let (Some((id, verified)), None) = (found.next(), found.next()) else {
            return Err(format!("the trusted workspace has no single package {package:?}"));
        };
        let location = verified
            .location
            .as_deref()
            .ok_or("the verified package is outside the repository")?;
        let own = if editable.is_empty() {
            let directory = verified.directory.clone();
            Some(directory.ok_or("the verified package is outside the repository")?)
        } else {
            None
        };
        let patterns = if own.is_some() {
            let segments = location.split('/').filter(|segment| !segment.is_empty());
            let rest = ["src", "**", "*.rs"];
            vec![Pattern(segments.chain(rest).map(str::to_owned).collect())]
        } else {
            editable
                .iter()
                .map(|pattern| Pattern::parse(pattern))
                .collect::<Result<_, _>>()?
        };
        let build_time = self.build_time_packages(id)?;
        let mut fixed = self.fixed.clone();
        let mut directories = BTreeMap::new();
        for (id, package) in &self.packages {
            let fixed_package = build_time.contains(id.as_str());
            if let Some(directory) = &package.directory {
                directories.insert(directory.clone(), fixed_package);
            }
            if fixed_package {
                fixed.directories.extend(package.elsewhere.iter().cloned());
            }
        }
        for link in &self.fixed.links {
            let lower = link.to_lowercase();
            if ancestors(&lower).find_map(|directory| directories.get(directory)) == Some(&true) {
                fixed.fix_target(&self.root, link);
            }
        }
        Ok(EditRules {
            package: package.to_owned(),
            patterns,
            own,
            fixed,
            directories,
        })
    }

    /// Everything that runs while `verified` is compiled: procedural macros,
    /// dependencies of build scripts, and whatever those need.
    fn build_time_packages(&self, verified: &str) -> Result<BTreeSet<&str>, String> {
        let mut seen = BTreeSet::new();
        let mut queue = vec![(verified, false)];
        while let Some((id, build_time)) = queue.pop() {
            let (Some((id, _)), Some(edges)) =
                (self.packages.get_key_value(id), self.dependencies.get(id))
            else {
                return Err("Cargo left out a dependency of the verified package".into());
            };
            if !seen.insert((id.as_str(), build_time)) {
                continue;
            }
            for edge in edges {
                // Only the package under test compiles its dev-dependencies.
                if !edge.build && !edge.normal && id != verified {
                    continue;
                }
                let macros = self
                    .packages
                    .get(&edge.package)
                    .is_some_and(|package| package.macros);
                queue.push((&edge.package, build_time || edge.build || macros));
            }
        }
        Ok(seen
            .into_iter()
            .filter(|(id, build_time)| *build_time && *id != verified)
            .map(|(id, _)| id)
            .collect())
    }
}

/// What a candidate for one package may change.
#[derive(Debug)]
pub struct EditRules {
    package: String,
    patterns: Vec<Pattern>,
    /// Set for the default: the file must belong to this very package.
    own: Option<String>,
    fixed: FixedPaths,
    /// Package directories, and whether the package acts at build time.
    directories: BTreeMap<String, bool>,
}

impl EditRules {
    /// Judges `git diff --raw -z --no-renames` between base and candidate.
    pub fn check(&self, raw: &str) -> Result<(), String> {
        for path in changed_files(raw)? {
            if let Some(reason) = self.fixed.reason(path) {
                return Err(never_allowed(path, reason));
            }
            let lower = path.to_lowercase();
            let build_time = ancestors(&lower).find_map(|directory| self.directories.get(directory));
            if build_time == Some(&true) {
                return Err(never_allowed(
                    path,
                    "belongs to a package that runs while the verified package is built",
                ));
            }
            let foreign = self.own.as_ref().is_some_and(|own| {
                let owner = ancestors(&lower).find(|directory| {
                    self.directories.contains_key(*directory)
                        || self.fixed.package_roots.contains(*directory)
                });
                owner != Some(own.as_str())
            });
            if foreign || !self.patterns.iter().any(|pattern| pattern.matches(path)) {
                return Err(format!(
                    "{} is outside the paths that a candidate for package {:?} may change. Only the operator of the independent verifier can allow it, with \"editable\" in the verifier policy",
                    shown(path),
                    self.package
                ));
            }
        }
        Ok(())
    }
}

fn never_allowed(path: &str, reason: &str) -> String {
    format!(
        "{} {reason}, so no verifier policy can allow a candidate to change it. The operator has to change it on the trusted branch",
        shown(path)
    )
}

/// The candidate chose this text, so it is escaped and bounded.
fn shown(path: &str) -> String {
    let mut text: String = path.chars().take(SHOWN_PATH_CHARS).collect();
    if text.len() < path.len() {
        text.push('…');
    }
    format!("{text:?}")
}

/// Lists the files a patch adds, edits or deletes. Refuses everything else:
/// mode changes, links, submodules and executable additions.
fn changed_files(raw: &str) -> Result<Vec<&str>, String> {
    const MISSING: &str = "000000";
    let mut fields = raw.split('\0');
    let mut changes = Vec::new();
    while let Some(record) = fields.next().filter(|record| !record.is_empty()) {
        let columns: Vec<_> = record.split_whitespace().collect();
        let ([old, new, _, _, status], Some(path)) =
            (columns.as_slice(), fields.next().filter(|path| !path.is_empty()))
        else {
            return Err("patch staged an unsupported Git change".to_owned());
        };
        let old = old.trim_start_matches(':');
        let regular = |mode: &str| matches!(mode, "100644" | "100755");
        let allowed = match *status {
            "M" => old == *new && regular(old),
            "A" => old == MISSING && *new == "100644",
            "D" => regular(old) && *new == MISSING,
            _ => false,
        };
        if !allowed {
            return Err(format!(
                "{} changes a file mode, or is a link, a submodule or an executable. A candidate may only add, edit or delete ordinary files, and no verifier policy can allow more",
                shown(path)
            ));
        }
        changes.push(path);
    }
    if changes.is_empty() {
        return Err("patch did not change any file".to_owned());
    }
    Ok(changes)
}

fn canonical(checkout: &Path) -> Result<PathBuf, String> {
    checkout
        .canonicalize()
        .map_err(|_| "trusted checkout is unavailable".to_owned())
}

/// The repository path of `path` in lowercase, or `None` outside of it.
fn relative(root: &Path, path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for part in path.strip_prefix(root).ok()?.components() {
        match part {
            std::path::Component::Normal(part) => parts.push(part.to_str()?),
            std::path::Component::ParentDir => {
                parts.pop()?;
            }
            _ => {}
        }
    }
    Some(parts.join("/").to_lowercase())
}

/// Every directory above `path`, deepest first, ending with the root `""`.
fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(parent(path)), |directory| {
        (!directory.is_empty()).then(|| parent(directory))
    })
}

fn is_within(path: &str, directory: &str) -> bool {
    directory.is_empty()
        || path
            .strip_prefix(directory)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(directory, _)| directory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn edit(path: &str) -> String {
        format!(":100644 100644 aaaaaaa bbbbbbb M\0{path}\0")
    }

    fn listing(paths: &[&str]) -> String {
        paths
            .iter()
            .map(|path| format!("100644 {} 0\t{path}\0", "a".repeat(40)))
            .collect()
    }

    /// `app` is verified. It uses `util`, the macro crate `macros` (which needs
    /// `syntax`) and, from its build script, `gen` (which needs `shared`).
    fn workspace(root: &Path) -> Result<TrustedBuild, String> {
        let package = |name: &str, kind: &str, extra: Value| {
            let mut targets = vec![json!({
                "kind": [kind], "src_path": root.join(name).join("src/lib.rs")
            })];
            targets.extend(extra.as_array().cloned().unwrap_or_default());
            json!({"id": name, "name": name, "targets": targets,
                "manifest_path": root.join(name).join("Cargo.toml")})
        };
        let edge = |name: &str, kind: Value| json!({"pkg": name, "dep_kinds": [{"kind": kind}]});
        let metadata = json!({
            "workspace_members": ["app", "util", "macros", "gen", "helpers", "other"],
            "packages": [
                package("app", "lib", json!([
                    {"kind": ["custom-build"], "src_path": root.join("app/src/setup/main.rs")}
                ])),
                package("util", "lib", json!([])),
                package("macros", "proc-macro", json!([])),
                package("syntax", "lib", json!([])),
                package("gen", "lib", json!([
                    {"kind": ["bin"], "src_path": root.join("tools/gen/main.rs")}
                ])),
                package("shared", "lib", json!([])),
                package("helpers", "lib", json!([])),
                package("other", "lib", json!([])),
            ],
            "resolve": {"nodes": [
                {"id": "app", "deps": [edge("util", json!(null)), edge("macros", json!(null)),
                    edge("gen", json!("build")), edge("helpers", json!("dev"))]},
                {"id": "util", "deps": [edge("other", json!("dev"))]},
                {"id": "macros", "deps": [edge("syntax", json!(null))]},
                {"id": "syntax", "deps": []},
                {"id": "gen", "deps": [edge("shared", json!(null)), edge("app", json!("dev"))]},
                {"id": "shared", "deps": []},
                {"id": "helpers", "deps": [edge("app", json!(null))]},
                {"id": "other", "deps": []},
            ]}
        });
        let tracked = listing(&["app/Cargo.toml", "util/Cargo.toml", "app/src/nested/Cargo.toml"]);
        TrustedBuild::parse(root, FixedPaths::read(root, &tracked)?, &metadata)
    }

    #[test]
    fn patterns_match_whole_paths() -> TestResult {
        for (pattern, path, expected) in [
            ("a/src/**/*.rs", "a/src/lib.rs", true),
            ("a/src/**/*.rs", "a/src/x/y/z.rs", true),
            ("a/src/**/*.rs", "b/a/src/lib.rs", false),
            ("a/src/**/*.rs", "a/src/lib.rs.txt", false),
            ("a/src/*.rs", "a/src/x/y.rs", false),
            ("a/**", "a/anything/at/all", true),
            ("a/**", "ab/c", false),
            ("docs/*guide*.md", "docs/a-guide-b.md", true),
            ("docs/*guide*.md", "docs/a.md", false),
            ("README.md", "README.md", true),
            ("README.md", "readme.md", false),
        ] {
            assert_eq!(Pattern::parse(pattern)?.matches(path), expected, "{pattern} {path}");
        }
        for pattern in ["", "/etc", "a//b", "../a", "a/./b", "a**/b", "a/?.rs", "a/[b].rs", "{a,b}"] {
            assert!(Pattern::parse(pattern).is_err(), "{pattern}");
        }
        assert!(validate_patterns(&[]).is_err());
        assert!(validate_patterns(&["src/**".into(), "/x".into()]).is_err());
        Ok(())
    }

    #[test]
    fn the_default_is_rust_source_of_the_verified_package() -> TestResult {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let rules = workspace(&root)?.rules("app", &[])?;
        for raw in [
            edit("app/src/lib.rs"),
            edit("app/src/settings/build.rs"),
            ":000000 100644 0000000 bbbbbbb A\0app/src/new.rs\0".into(),
            ":100644 000000 aaaaaaa 0000000 D\0app/src/old.rs\0".into(),
            format!("{}{}", edit("app/src/a.rs"), edit("app/src/b/c.rs")),
        ] {
            assert_eq!(rules.check(&raw), Ok(()), "{raw:?}");
        }
        for path in [
            "app/src/data.txt",
            "app/tests/x.rs",
            "app/link.rs",
            "app/src/nested/src/lib.rs",
            "util/src/lib.rs",
            "ci/link.sh",
            "vendor/dep/src/lib.rs",
            "README.md",
        ] {
            let error = rules.check(&edit(path)).err().ok_or(path)?;
            assert!(error.contains(path) && error.contains("Only the operator"), "{error}");
        }
        // One bad path among good ones is enough.
        assert!(rules.check(&format!("{}{}", edit("app/src/a.rs"), edit("x"))).is_err());
        Ok(())
    }

    #[test]
    fn build_time_files_stay_fixed_under_the_widest_policy() -> TestResult {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let rules = workspace(&root)?.rules("app", &["**".into()])?;
        for path in [
            ".cargo/config.toml",
            "app/src/.CARGO/config",
            "app/Cargo.toml",
            "new/cargo.TOML",
            "Cargo.lock",
            "app/build.rs",
            "app/Build.rs",
            "app/src/setup/main.rs",
            "rust-toolchain",
            "app/rust-toolchain.toml",
            "app/.gitattributes",
            ".scarlett-verification-policy.json",
            "macros/src/lib.rs",
            "macros/README.md",
            "syntax/src/lib.rs",
            "gen/src/lib.rs",
            "shared/src/lib.rs",
            "tools/gen/helper.rs",
        ] {
            let error = rules.check(&edit(path)).err().ok_or(path)?;
            assert!(error.contains(path) && error.contains("no verifier policy"), "{error}");
        }
        for path in ["app/src/build.rs", "util/src/lib.rs", "helpers/src/lib.rs", "other/src/lib.rs"] {
            assert_eq!(rules.check(&edit(path)), Ok(()), "{path}");
        }
        // A build-time package may be the one that is verified.
        let own = workspace(&root)?.rules("macros", &[])?;
        assert_eq!(own.check(&edit("macros/src/lib.rs")), Ok(()));
        assert!(own.check(&edit("syntax/src/lib.rs")).is_err());
        assert!(workspace(&root)?.rules("absent", &[]).is_err());
        assert!(workspace(&root)?.rules("syntax", &[]).is_err(), "not a workspace member");
        Ok(())
    }

    #[test]
    fn only_ordinary_files_can_be_changed() {
        let fixed = FixedPaths::default();
        for raw in [
            ":000000 100755 0000000 bbbbbbb A\0src/new.rs\0",
            ":000000 120000 0000000 bbbbbbb A\0src/link.rs\0",
            ":000000 160000 0000000 bbbbbbb A\0src/module\0",
            ":100644 120000 aaaaaaa bbbbbbb T\0src/lib.rs\0",
            ":120000 120000 aaaaaaa bbbbbbb M\0src/lib.rs\0",
            ":120000 000000 aaaaaaa 0000000 D\0src/lib.rs\0",
            ":160000 160000 aaaaaaa bbbbbbb M\0src/lib.rs\0",
            ":100644 100755 aaaaaaa bbbbbbb M\0src/lib.rs\0",
            ":100644 100644 aaaaaaa bbbbbbb R100\0src/a.rs\0src/b.rs\0",
            ":100644 100644 aaaaaaa bbbbbbb U\0src/a.rs\0",
            "nonsense\0src/a.rs\0",
            "",
        ] {
            assert!(fixed.check(raw).is_err(), "{raw:?}");
        }
        assert!(fixed.check(":100644 100755 a b M\0src/lib.rs\0").is_err_and(|error| error.contains("src/lib.rs")));
    }

    #[test]
    fn protected_links_protect_their_targets() -> TestResult {
        let root = tempfile::tempdir()?;
        for directory in ["src", "ci/cargo", "tests"] {
            fs::create_dir_all(root.path().join(directory))?;
        }
        for file in ["src/setup.rs", "src/cases.rs", "src/lib.rs", "ci/cargo/config.toml"] {
            fs::write(root.path().join(file), "")?;
        }
        let link = |target: &str, path: &str| std::os::unix::fs::symlink(target, root.path().join(path));
        link("src/setup.rs", "build.rs")?;
        link("ci/cargo", ".cargo")?;
        link("../src/cases.rs", "tests/cases.rs")?;
        link("lib.rs", "src/alias.rs")?;
        let mut tracked = listing(&["Cargo.toml"]);
        for path in ["build.rs", ".cargo", "tests/cases.rs", "src/alias.rs"] {
            tracked.push_str(&format!("120000 {} 0\t{path}\0", "a".repeat(40)));
        }
        let fixed = FixedPaths::read(root.path(), &tracked)?;
        for path in ["src/setup.rs", "ci/cargo/config.toml", "src/cases.rs"] {
            assert!(fixed.check(&edit(path)).is_err(), "{path}");
        }
        assert_eq!(fixed.check(&edit("src/lib.rs")), Ok(()));
        Ok(())
    }

    #[test]
    fn unreadable_metadata_is_an_error() -> TestResult {
        let root = tempfile::tempdir()?;
        let read = |cargo: &str| {
            TrustedBuild::read(
                root.path(),
                FixedPaths::default(),
                Path::new(cargo),
                Path::new("/usr/bin/false"),
                root.path(),
            )
        };
        assert!(read("/usr/bin/false").is_err());
        assert!(read("/usr/bin/true").is_err());
        for metadata in [json!({}), json!({"packages": [], "workspace_members": []})] {
            assert!(TrustedBuild::parse(root.path(), FixedPaths::default(), &metadata).is_err());
        }
        Ok(())
    }
}
