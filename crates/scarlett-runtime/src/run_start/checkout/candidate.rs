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
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use serde_json::Value;
use tokio::process::Command;

use crate::sandbox::bwrap::merged_usr_symlinks;
use crate::sandbox::compiler_image::toolchain_root;
use crate::sandbox::vendor::LockedSources;
use crate::sandbox::{FetchCancellation, Toolchain};

const POLICY_FILE: &str = ".scarlett-verification-policy.json";
/// Where Cargo finds the trusted checkout.
const WORKSPACE: &str = "/workspace";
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

// Each row records which input prefixes match the pattern so far.
// A wildcard consumes nothing (previous row) or one more item (current row).
fn wildcard_match<P, T>(
    pattern: &[P],
    input: &[T],
    star: impl Fn(&P) -> bool,
    matches: impl Fn(&P, &T) -> bool,
) -> bool {
    let mut row = vec![false; input.len() + 1];
    let Some(first) = row.first_mut() else {
        return false;
    };
    *first = true;
    for token in pattern {
        let wildcard = star(token);
        let mut previous = match row.first() {
            Some(first) => *first,
            None => return false,
        };
        match row.first_mut() {
            Some(first) => *first &= wildcard,
            None => return false,
        }
        let mut left = match row.first() {
            Some(first) => *first,
            None => return false,
        };
        for (cell, item) in row.iter_mut().skip(1).zip(input) {
            let next = if wildcard {
                *cell || left
            } else {
                previous && matches(token, item)
            };
            previous = *cell;
            *cell = next;
            left = next;
        }
    }
    row.last() == Some(&true)
}

fn matches_segments(pattern: &[String], path: &[&str]) -> bool {
    wildcard_match(
        pattern,
        path,
        |p| p == "**",
        |p, name| matches_name(p, name),
    )
}

fn matches_name(pattern: &str, name: &str) -> bool {
    if !pattern.contains('*') {
        return pattern == name;
    }
    wildcard_match(
        pattern.as_bytes(),
        name.as_bytes(),
        |b| *b == b'*',
        |a, b| a == b,
    )
}

/// Checks an operator's list when the policy is loaded.
pub fn validate_patterns(patterns: &[String]) -> Result<(), String> {
    if patterns.is_empty() {
        return Err("editable must name at least one path; leave it out for the default".into());
    }
    patterns
        .iter()
        .try_for_each(|pattern| Pattern::parse(pattern).map(|_| ()))
}

/// Paths that no policy can open. Compared in lowercase.
#[derive(Clone, Debug, Default)]
pub struct FixedPaths {
    package_roots: BTreeSet<String>,
    files: BTreeSet<String>,
    directories: BTreeSet<String>,
    links: Vec<Link>,
}

#[derive(Clone, Debug)]
struct Link {
    path: String,
    /// The real path at the end of all links, in lowercase.
    target: String,
    leads_to_directory: bool,
}

impl FixedPaths {
    /// `listing` is the output of `git ls-files -s -z` or `git ls-tree -r -z`
    /// for the trusted base. Every link in it has to lead to something inside
    /// the checkout: a candidate could otherwise create the target.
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
                let real = match root.join(path).canonicalize() {
                    Ok(real) => real,
                    Err(_) => {
                        return Err(format!(
                            "the link {} on the trusted branch leads nowhere or out of the repository, so no candidate can be approved until the operator fixes it",
                            shown(path)
                        ));
                    }
                };
                let Some(target) = relative(&root, &real) else {
                    return Err(format!(
                        "the link {} on the trusted branch leads nowhere or out of the repository, so no candidate can be approved until the operator fixes it",
                        shown(path)
                    ));
                };
                fixed.links.push(Link {
                    path: path.to_owned(),
                    target: target.to_lowercase(),
                    leads_to_directory: real.is_dir(),
                });
            }
        }
        fixed.follow_links(|_| false);
        Ok(fixed)
    }

    /// Fixes what protected links lead to, until nothing new turns up. Links
    /// are protected when they are fixed, part of a test, or in a build-time
    /// package.
    fn follow_links(&mut self, build_time: impl Fn(&str) -> bool) {
        for _ in 0..=self.links.len() {
            let known = self.files.len() + self.directories.len();
            for link in self.links.clone() {
                let path = link.path.to_lowercase();
                if path.split('/').any(|part| part == "tests")
                    || build_time(&path)
                    || self.reason(&path).is_some()
                {
                    let fixed = if link.leads_to_directory {
                        &mut self.directories
                    } else {
                        &mut self.files
                    };
                    fixed.insert(link.target);
                }
            }
            if known == self.files.len() + self.directories.len() {
                return;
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
        } else if path.split('/').any(|directory| directory == "tests") {
            Some("belongs to the trusted tests")
        } else if path.split('/').zip(path.split('/').skip(1)).any(
            |(directory, child)| directory == ".scarlett" && child == "contracts",
        ) {
            Some("belongs to the trusted acceptance contracts")
        } else if name == POLICY_FILE {
            Some("is the verification policy of the repository")
        } else if path
            .split('/')
            .any(|part| matches!(part, ".moon" | ".github" | ".gitlab"))
            || matches!(
                name,
                "moon.yml"
                    | ".gitlab-ci.yml"
                    | "clippy.toml"
                    | ".clippy.toml"
                    | "rustfmt.toml"
                    | ".rustfmt.toml"
                    | "deny.toml"
                    | "nextest.toml"
            )
        {
            Some("configures the checks that judge the candidate")
        } else if name == ".gitattributes" {
            Some("changes how Git checks files out")
        } else if name == "build.rs" && self.package_roots.contains(parent(&path)) {
            Some("is a build script")
        } else if self.files.contains(&path)
            || self
                .directories
                .iter()
                .any(|directory| is_within(&path, directory))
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
    fixed: FixedPaths,
    packages: BTreeMap<String, Package>,
    dependencies: BTreeMap<String, Vec<Dependency>>,
}

struct Package {
    name: String,
    member: bool,
    /// Real directory in the repository. Absent for outside packages.
    directory: Option<String>,
    macros: bool,
    /// Directories of targets that lie outside `directory`.
    elsewhere: Vec<String>,
}

struct Dependency {
    package: String,
    build: bool,
    normal: bool,
}

fn cargo_metadata_command(
    root: &Path,
    home: &Path,
    toolchain: &Path,
    mounts: Vec<OsString>,
) -> Command {
    let mut command = Command::new("/usr/bin/timeout");
    command
        .args(["--kill-after=5s", "60s", "/usr/bin/bwrap"])
        .args(["--unshare-all", "--die-with-parent", "--clearenv"])
        .args(["--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"])
        .args(["--ro-bind", "/usr", "/usr"])
        .args(
            merged_usr_symlinks()
                .into_iter()
                .flat_map(|(target, link)| ["--symlink".into(), target, link]),
        )
        .args(mounts)
        .arg("--ro-bind")
        .arg(toolchain)
        .arg("/toolchain")
        .arg("--bind")
        .arg(home)
        .arg("/cargo")
        .arg("--ro-bind")
        .arg(root)
        .args([WORKSPACE, "--chdir", WORKSPACE])
        .args(["--setenv", "PATH", "/toolchain/bin:/usr/bin"])
        .args(["--setenv", "HOME", "/cargo"])
        .args(["--setenv", "CARGO_HOME", "/cargo"])
        .args(["--setenv", "RUSTC", "/toolchain/bin/rustc"])
        .args(["--setenv", "RUSTC_WRAPPER", ""])
        .args(["--setenv", "RUSTC_WORKSPACE_WRAPPER", ""])
        .args([
            "--",
            "/toolchain/bin/cargo",
            "metadata",
            "--offline",
            "--locked",
        ])
        .args(["--all-features", "--format-version", "1"])
        .env_clear()
        .stdin(Stdio::null())
        .kill_on_drop(true);
    command
}

fn vendor_mounts(root: &Path, home: &Path) -> Result<Vec<OsString>, String> {
    let mut mounts = Vec::new();
    if let Some(vendor) =
        std::env::var_os("SCARLETT_CARGO_VENDOR").filter(|value| !value.is_empty())
    {
        fs::write(
            home.join("config.toml"),
            LockedSources::parse(&match fs::read_to_string(root.join("Cargo.lock")) {
                Ok(lock) => lock,
                Err(_) => String::new(),
            })
            .cargo_config("/vendor"),
        )
        .map_err(|_| "could not configure vendored dependencies")?;
        mounts.extend(["--ro-bind".into(), vendor, "/vendor".into()]);
    }
    Ok(mounts)
}

impl TrustedBuild {
    /// Asks Cargo about the trusted checkout. Cargo sees what a sandboxed build
    /// sees and nothing else, so no configuration of the user reaches it.
    pub(crate) async fn read(
        checkout: &Path,
        fixed: FixedPaths,
        cargo: &Path,
        rustc: &Path,
        scratch: &Path,
        mut cancel: FetchCancellation,
    ) -> Result<Self, String> {
        let root = canonical(checkout)?;
        let home = tempfile::Builder::new()
            .prefix("cargo-metadata-")
            .tempdir_in(scratch)
            .map_err(|_| "could not create a private Cargo home")?;
        crate::sandbox::vendor_fetch::fetch_missing(&root, cancel.clone()).await;
        if cancel.cancelled() {
            return Err("Reading trusted packages was cancelled".into());
        }
        let mounts = vendor_mounts(&root, home.path())?;
        let toolchain = Toolchain {
            cargo: cargo.to_owned(),
            rustc: rustc.to_owned(),
        };
        let toolchain = toolchain_root(&toolchain).map_err(|error| error.to_string())?;
        let mut command = cargo_metadata_command(&root, home.path(), toolchain, mounts);
        let output = tokio::select! {
            biased;
            _ = cancel.wait() => return Err("Reading trusted packages was cancelled".into()),
            output = command.output() => output,
        }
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
        let text = |value: &Value| match value.as_str() {
            Some(value) => Ok(value.to_owned()),
            None => Err(UNKNOWN),
        };
        let members = metadata_list(json_field(metadata, "workspace_members"))?;
        let mut packages = BTreeMap::new();
        for package in metadata_list(json_field(metadata, "packages"))? {
            let id = text(json_field(package, "id"))?;
            let manifest = text(json_field(package, "manifest_path"))?;
            let location = Path::new(&manifest).parent().ok_or(UNKNOWN)?;
            let directory = real_path(root, location)?;
            let mut macros = false;
            let mut elsewhere = Vec::new();
            for target in metadata_list(json_field(package, "targets"))? {
                let source = text(json_field(target, "src_path"))?;
                let kinds = metadata_list(json_field(target, "kind"))?;
                macros |= kinds.iter().any(|kind| kind == "proc-macro");
                let Some(source) = real_path(root, Path::new(&source))? else {
                    continue;
                };
                if kinds.iter().any(|kind| kind == "custom-build") {
                    fixed.files.insert(source.to_lowercase());
                }
                if directory
                    .as_ref()
                    .is_none_or(|directory| !is_within(&source, directory))
                {
                    elsewhere.push(parent(&source).to_lowercase());
                }
            }
            let member = members.iter().any(|member| member.as_str() == Some(&id));
            packages.insert(
                id,
                Package {
                    name: text(json_field(package, "name"))?,
                    member,
                    directory,
                    macros,
                    elsewhere,
                },
            );
        }
        let mut dependencies = BTreeMap::new();
        for node in metadata_list(json_field(json_field(metadata, "resolve"), "nodes"))? {
            let mut edges = Vec::new();
            for dependency in metadata_list(json_field(node, "deps"))? {
                let kinds = metadata_list(json_field(dependency, "dep_kinds"))?;
                edges.push(Dependency {
                    package: text(json_field(dependency, "pkg"))?,
                    build: kinds.iter().any(|kind| json_field(kind, "kind") == "build"),
                    normal: kinds.iter().any(|kind| json_field(kind, "kind").is_null()),
                });
            }
            dependencies.insert(text(json_field(node, "id"))?, edges);
        }
        fixed.follow_links(|_| false);
        Ok(Self {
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
            return Err(format!(
                "the trusted workspace has no single package {package:?}"
            ));
        };
        let location = verified
            .directory
            .as_deref()
            .ok_or("the verified package is outside the repository")?;
        let own = editable.is_empty().then(|| location.to_lowercase());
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
                directories.insert(directory.to_lowercase(), fixed_package);
            }
            if fixed_package {
                fixed.directories.extend(package.elsewhere.iter().cloned());
            }
        }
        fixed.follow_links(|path| {
            ancestors(path).find_map(|directory| directories.get(directory)) == Some(&true)
        });
        Ok(EditRules {
            package: package.to_owned(),
            location: location.to_owned(),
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
    /// Directory of the package, relative to the repository root.
    location: String,
    patterns: Vec<Pattern>,
    /// Set for the default: the file must belong to this very package.
    own: Option<String>,
    fixed: FixedPaths,
    /// Package directories, and whether the package acts at build time.
    directories: BTreeMap<String, bool>,
}

impl EditRules {
    pub fn package_directory(&self) -> &str {
        &self.location
    }

    /// Judges `git diff --raw -z --no-renames` between base and candidate.
    pub fn check(&self, raw: &str) -> Result<(), String> {
        for path in changed_files(raw)? {
            if let Some(reason) = self.fixed.reason(path) {
                return Err(never_allowed(path, reason));
            }
            let lower = path.to_lowercase();
            let build_time =
                ancestors(&lower).find_map(|directory| self.directories.get(directory));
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

fn metadata_list(value: &Value) -> Result<&[Value], &'static str> {
    match value.as_array() {
        Some(value) => Ok(value),
        None => Err("Cargo described the trusted packages in an unknown format"),
    }
}

fn json_field<'a>(value: &'a Value, name: &str) -> &'a Value {
    match value.get(name) {
        Some(value) => value,
        None => &Value::Null,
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
        let ([old, new, _, _, status], Some(path)) = (
            columns.as_slice(),
            fields.next().filter(|path| !path.is_empty()),
        ) else {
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

/// The repository path of a resolved `path`, or `None` outside of it.
fn relative(root: &Path, path: &Path) -> Option<String> {
    match path.strip_prefix(root) {
        Ok(path) => path.to_str().map(str::to_owned),
        Err(_) => None,
    }
}

/// Follows every link in a path that Cargo reported. `None` means outside the
/// workspace. A path that only seems to be inside is an error. The last part
/// may be missing: a manifest can name a file that does not exist yet.
fn real_path(root: &Path, reported: &Path) -> Result<Option<String>, String> {
    let Ok(path) = reported.strip_prefix(WORKSPACE) else {
        return Ok(None);
    };
    let path = root.join(path);
    let path = match path
        .canonicalize()
        .or_else(|error| match (path.parent(), path.file_name()) {
            (Some(parent), Some(name)) => Ok(parent.canonicalize()?.join(name)),
            _ => Err(error),
        }) {
        Ok(path) => path,
        Err(_) => {
            return Err(
                "a trusted manifest names a path that leads out of the repository".to_owned(),
            );
        }
    };
    match relative(root, &path) {
        Some(path) => Ok(Some(path)),
        None => Err("a trusted manifest names a path that leads out of the repository".to_owned()),
    }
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
    fn workspace(checkout: &Path) -> Result<TrustedBuild, String> {
        for name in [
            "app/src/setup",
            "app/src/nested",
            "util/src",
            "macros/src",
            "syntax/src",
            "gen/src",
            "shared/src",
            "helpers/src",
            "other/src",
            "tools/gen",
        ] {
            fs::create_dir_all(checkout.join(name)).map_err(|error| error.to_string())?;
        }
        let root = Path::new(WORKSPACE);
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
        let tracked = listing(&[
            "app/Cargo.toml",
            "util/Cargo.toml",
            "app/src/nested/Cargo.toml",
        ]);
        TrustedBuild::parse(checkout, FixedPaths::read(checkout, &tracked)?, &metadata)
    }

    #[test]
    fn repeated_wildcards_do_not_backtrack() {
        let glob = format!("{}z", "*a".repeat(80));
        assert!(!matches_name(&glob, &"a".repeat(160)));
        assert!(matches_name("*é*雪", "aé雪"));
        let segments = vec!["**".to_owned(); 80];
        assert!(matches_segments(&segments, &["a"; 160]));
        let mut missing = segments;
        missing.push("z".to_owned());
        assert!(!matches_segments(&missing, &["a"; 160]));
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
            assert_eq!(
                Pattern::parse(pattern)?.matches(path),
                expected,
                "{pattern} {path}"
            );
        }
        for pattern in [
            "", "/etc", "a//b", "../a", "a/./b", "a**/b", "a/?.rs", "a/[b].rs", "{a,b}",
        ] {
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
            assert!(
                error.contains(path) && error.contains("Only the operator"),
                "{error}"
            );
        }
        // One bad path among good ones is enough.
        assert!(
            rules
                .check(&format!("{}{}", edit("app/src/a.rs"), edit("x")))
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn candidate_cannot_change_clause_tests_under_explicit_edit_policy() -> TestResult {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        let rules = workspace(&root)?.rules("app", &["**".into()])?;
        assert!(rules.check(&edit("app/tests/spec_001_behavior.rs")).is_err());
        assert!(rules.check(&edit(".scarlett/contracts/1.json")).is_err());
        assert!(rules.check(&edit("app/src/lib.rs")).is_ok());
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
            ".moon/tasks/all.yml",
            "app/moon.yml",
            ".github/workflows/ci.yml",
            ".gitlab-ci.yml",
            "app/Clippy.toml",
            ".config/nextest.toml",
            "app/.gitattributes",
            ".scarlett-verification-policy.json",
            "macros/src/lib.rs",
            "macros/README.md",
            "syntax/src/lib.rs",
            "gen/src/lib.rs",
            "shared/src/lib.rs",
            "tools/gen/helper.rs",
            "app/tests/acceptance/contract.rs",
            "app/TESTS/ACCEPTANCE/fixtures/input.json",
        ] {
            let error = rules.check(&edit(path)).err().ok_or(path)?;
            assert!(
                error.contains(path) && error.contains("no verifier policy"),
                "{error}"
            );
        }
        for path in [
            "app/src/build.rs",
            "app/tests/regression.rs",
            "util/src/lib.rs",
            "helpers/src/lib.rs",
            "other/src/lib.rs",
        ] {
            assert_eq!(rules.check(&edit(path)), Ok(()), "{path}");
        }
        // A build-time package may be the one that is verified.
        let own = workspace(&root)?.rules("macros", &[])?;
        assert_eq!(own.check(&edit("macros/src/lib.rs")), Ok(()));
        assert!(own.check(&edit("syntax/src/lib.rs")).is_err());
        assert!(workspace(&root)?.rules("absent", &[]).is_err());
        assert!(
            workspace(&root)?.rules("syntax", &[]).is_err(),
            "not a workspace member"
        );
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
        assert!(
            fixed
                .check(":100644 100755 a b M\0src/lib.rs\0")
                .is_err_and(|error| error.contains("src/lib.rs"))
        );
    }

    #[test]
    fn protected_links_protect_their_targets() -> TestResult {
        let root = tempfile::tempdir()?;
        for directory in ["src", "ci/cargo", "tests"] {
            fs::create_dir_all(root.path().join(directory))?;
        }
        for file in [
            "src/setup.rs",
            "src/cases.rs",
            "src/lib.rs",
            "ci/cargo/config.toml",
        ] {
            fs::write(root.path().join(file), "")?;
        }
        let link =
            |target: &str, path: &str| std::os::unix::fs::symlink(target, root.path().join(path));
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

        // Without a target inside the checkout, no candidate can be judged.
        for target in ["src/absent.rs", "../outside.rs", "/usr"] {
            let _ = fs::remove_file(root.path().join("docs"));
            link(target, "docs")?;
            let error = FixedPaths::read(root.path(), &format!("120000 a 0\tdocs\0"))
                .err()
                .ok_or(target)?;
            assert!(error.contains("docs"), "{error}");
        }
        Ok(())
    }

    #[test]
    fn build_time_packages_are_found_through_links() -> TestResult {
        let root = tempfile::tempdir()?;
        let root = root.path().canonicalize()?;
        fs::create_dir_all(root.join("real/deep/gen/src"))?;
        fs::create_dir_all(root.join("app/src"))?;
        for file in [
            "real/deep/gen/src/lib.rs",
            "app/src/one.rs",
            "app/src/two.rs",
        ] {
            fs::write(root.join(file), "")?;
        }
        // `gen` is reached through two links and has links of its own.
        let link = |target: &str, path: &str| std::os::unix::fs::symlink(target, root.join(path));
        link("real/deep", "middle")?;
        link("middle/gen", "gen")?;
        link("../../../../app/src/one.rs", "real/deep/gen/src/one.rs")?;
        link("../../../../app/src/two.rs", "real/deep/gen/src/two.rs")?;
        let mut tracked = listing(&["app/Cargo.toml", "real/deep/gen/Cargo.toml"]);
        for path in [
            "gen",
            "middle",
            "real/deep/gen/src/one.rs",
            "real/deep/gen/src/two.rs",
        ] {
            tracked.push_str(&format!("120000 a 0\t{path}\0"));
        }
        let package = |name: &str| {
            json!({"id": name, "name": name,
                "manifest_path": format!("{WORKSPACE}/{name}/Cargo.toml"),
                "targets": [{"kind": ["lib"], "src_path": format!("{WORKSPACE}/{name}/src/lib.rs")}]})
        };
        let metadata = json!({
            "workspace_members": ["app", "gen"],
            "packages": [package("app"), package("gen")],
            "resolve": {"nodes": [
                {"id": "app", "deps": [{"pkg": "gen", "dep_kinds": [{"kind": "build"}]}]},
                {"id": "gen", "deps": []},
            ]}
        });
        let build = TrustedBuild::parse(&root, FixedPaths::read(&root, &tracked)?, &metadata)?;
        let rules = build.rules("app", &["**".into()])?;
        for path in [
            "real/deep/gen/src/lib.rs",
            "app/src/one.rs",
            "app/src/two.rs",
        ] {
            assert!(rules.check(&edit(path)).is_err(), "{path}");
        }
        assert_eq!(rules.check(&edit("app/src/lib.rs")), Ok(()));
        Ok(())
    }

    #[tokio::test]
    async fn unreadable_metadata_is_an_error() -> TestResult {
        let root = tempfile::tempdir()?;
        fs::create_dir(root.path().join("bin"))?;
        for program in ["/usr/bin/false", "/usr/bin/true"] {
            for name in ["cargo", "rustc"] {
                fs::copy(program, root.path().join("bin").join(name))?;
            }
            let build = TrustedBuild::read(
                root.path(),
                FixedPaths::default(),
                &root.path().join("bin/cargo"),
                &root.path().join("bin/rustc"),
                root.path(),
                FetchCancellation::Never,
            )
            .await;
            assert!(build.is_err(), "{program}");
        }
        for metadata in [json!({}), json!({"packages": [], "workspace_members": []})] {
            assert!(TrustedBuild::parse(root.path(), FixedPaths::default(), &metadata).is_err());
        }
        Ok(())
    }
}
