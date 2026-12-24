use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LockedSources {
    registry: BTreeSet<String>,
    git: BTreeMap<GitSource, BTreeSet<String>>,
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct GitSource {
    url: String,
    reference: Option<(String, String)>,
    commit: String,
}

impl GitSource {
    fn parse(source: &str) -> Option<Self> {
        let (location, commit) = source.strip_prefix("git+")?.rsplit_once('#')?;
        let (url, query) = match location.split_once('?') {
            Some((url, query)) => (url, Some(query)),
            None => (location, None),
        };
        let reference = match query {
            Some(query) => {
                let (kind, value) = query.split_once('=')?;
                if !matches!(kind, "rev" | "branch" | "tag") || !is_plain(value) {
                    return None;
                }
                Some((kind.to_owned(), value.to_owned()))
            }
            None => None,
        };
        let is_commit =
            matches!(commit.len(), 40 | 64) && commit.bytes().all(|byte| byte.is_ascii_hexdigit());
        (is_commit && is_plain(url)).then(|| Self {
            url: url.to_owned(),
            reference,
            commit: commit.to_owned(),
        })
    }
}

fn is_plain(value: &str) -> bool {
    !value.is_empty()
        && value.bytes().all(|byte| {
            byte.is_ascii_alphanumeric()
                || matches!(byte, b':' | b'/' | b'.' | b'-' | b'_' | b'~' | b'@' | b'+')
        })
}

/// A package of a lockfile that comes from outside the workspace. Its name and
/// version are safe to use in a path.
pub(crate) struct LockedPackage<'a> {
    pub(crate) name: &'a str,
    version: &'a str,
    pub(crate) source: &'a str,
    pub(crate) checksum: Option<&'a str>,
}

impl LockedPackage<'_> {
    pub(crate) fn directory(&self) -> String {
        format!("{}-{}", self.name, self.version)
    }
}

pub(crate) fn locked_packages(lock: &str) -> impl Iterator<Item = LockedPackage<'_>> {
    lock.split("[[package]]").skip(1).filter_map(|package| {
        let field = |key: &str| {
            package.lines().find_map(|line| {
                line.trim()
                    .strip_prefix(key)?
                    .strip_prefix(" = \"")?
                    .strip_suffix('"')
            })
        };
        let safe = |value: &str| {
            value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
        };
        let (name, version) = (field("name")?, field("version")?);
        (safe(name) && version.split('+').all(safe)).then_some(LockedPackage {
            name,
            version,
            source: field("source")?,
            checksum: field("checksum"),
        })
    })
}

impl LockedSources {
    pub(crate) fn parse(lock: &str) -> Self {
        let mut sources = Self::default();
        for package in locked_packages(lock) {
            let directory = package.directory();
            let source = package.source;
            if source.starts_with("registry+") {
                sources.registry.insert(directory);
            } else if let Some(git) = GitSource::parse(source) {
                sources.git.entry(git).or_default().insert(directory);
            }
        }
        sources
    }

    pub(crate) fn directories(&self) -> impl Iterator<Item = String> + '_ {
        let git = self.git.iter().flat_map(|(source, packages)| {
            packages
                .iter()
                .map(move |package| format!("git/{}/{package}", source.commit))
        });
        self.registry.iter().cloned().chain(git)
    }

    pub(crate) fn cargo_config(&self, directory: &str) -> String {
        let mut config = format!(
            "[source.crates-io]\nreplace-with = \"vendored-sources\"\n\n[source.vendored-sources]\ndirectory = \"{directory}\"\n"
        );
        for (index, source) in self.git.keys().enumerate() {
            let GitSource {
                url,
                reference,
                commit,
            } = source;
            let _ = write!(config, "\n[source.\"git-{index}\"]\ngit = \"{url}\"\n");
            if let Some((kind, value)) = reference {
                let _ = writeln!(config, "{kind} = \"{value}\"");
            }
            let _ = write!(
                config,
                "replace-with = \"vendored-git-{index}\"\n\n[source.vendored-git-{index}]\ndirectory = \"{directory}/git/{commit}\"\n"
            );
        }
        config
    }
}

#[cfg(test)]
mod tests {
    use super::LockedSources;

    const COMMIT: &str = "15cf31c3a0f67f762acf7c382b8322554b6415d3";

    fn directories(lock: &str) -> Vec<String> {
        LockedSources::parse(lock).directories().collect()
    }

    fn package(name: &str, version: &str, source: &str) -> String {
        format!("[[package]]\nname = \"{name}\"\nversion = \"{version}\"\nsource = \"{source}\"\n")
    }

    const REGISTRY: &str = "registry+https://github.com/rust-lang/crates.io-index";

    #[test]
    fn the_same_version_from_two_sources_stays_apart() {
        let git = format!("git+https://example.invalid/kit?rev={COMMIT}#{COMMIT}");
        let lock = [
            package("byteorder", "1.5.0", REGISTRY),
            package("byteorder", "1.5.0", &git),
            package("wasi", "0.11.1+wasi-snapshot-preview1", REGISTRY),
        ]
        .concat();
        assert_eq!(
            directories(&lock),
            [
                "byteorder-1.5.0".to_owned(),
                "wasi-0.11.1+wasi-snapshot-preview1".to_owned(),
                format!("git/{COMMIT}/byteorder-1.5.0"),
            ]
        );
        assert_eq!(
            LockedSources::parse(&lock).cargo_config("/vendor"),
            format!(
                "[source.crates-io]\nreplace-with = \"vendored-sources\"\n\n[source.vendored-sources]\ndirectory = \"/vendor\"\n\n[source.\"git-0\"]\ngit = \"https://example.invalid/kit\"\nrev = \"{COMMIT}\"\nreplace-with = \"vendored-git-0\"\n\n[source.vendored-git-0]\ndirectory = \"/vendor/git/{COMMIT}\"\n"
            )
        );
    }

    #[test]
    fn unsafe_names_and_sources_never_become_paths_or_configuration() {
        let commit = format!("#{COMMIT}");
        for lock in [
            package("../escape", "1.0.0", REGISTRY),
            package("escape", "../1.0.0", REGISTRY),
            package(
                "short",
                "1.0.0",
                "git+https://example.invalid/registry+x#abc",
            ),
            package(
                "climb",
                "1.0.0",
                "git+https://example.invalid/x#../../../../etc",
            ),
            package(
                "query",
                "1.0.0",
                &format!("git+https://example.invalid/x?other=1{commit}"),
            ),
            package(
                "inject",
                "1.0.0",
                &format!("git+https://example.invalid/x?rev=a%22b{commit}"),
            ),
            "[[package]]\nname = \"local\"\nversion = \"0.1.0\"\n".to_owned(),
        ] {
            assert!(directories(&lock).is_empty(), "{lock}");
        }
    }
}
