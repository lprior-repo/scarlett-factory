//! Native discovery of the original SKILL.md records on the Factory skill mount, as
//! `readFactorySkillOriginals(codeSkills)` in the shipped `@mastra/factory` 0.32.0-alpha.12
//! (`dist/skills/catalog.js`) resolves them through `FactorySkillSource` and
//! `resolveLocalFactorySkillsPath` (`dist/workspace.js`), with no repository source and no
//! created skills.
//!
//! Caller contract, outside this module: pass the process working directory (the oracle's
//! `process.cwd()`) and the rendered SKILL.md text of each code skill. The app supplies no code
//! skills: `src/mastra/index.ts` passes no `skills` option to `MastraFactory`. The nine bundled
//! texts are embedded from `factory-skill-originals-assets/` (provenance in its `MANIFEST.tsv`),
//! so nothing is read from `node_modules` at runtime.
//!
//! Uses the same original records as the project overlay projection.
//! Not covered here: YAML/frontmatter parsing, override storage, and routes.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::factory_skill_overrides_read::{Origin, Original};

/// The bundled originals, `factory-skill-originals-assets/<name>/SKILL.md`, byte-identical to
/// `@mastra/factory` 0.32.0-alpha.12 `factory-skills/<name>/SKILL.md`.
pub(super) const BUNDLED: [(&str, &str); 9] = [
    (
        "configure-factory-rules",
        include_str!("factory-skill-originals-assets/configure-factory-rules/SKILL.md"),
    ),
    (
        "factory-build",
        include_str!("factory-skill-originals-assets/factory-build/SKILL.md"),
    ),
    (
        "factory-gitlab-rereview",
        include_str!("factory-skill-originals-assets/factory-gitlab-rereview/SKILL.md"),
    ),
    (
        "factory-gitlab-review",
        include_str!("factory-skill-originals-assets/factory-gitlab-review/SKILL.md"),
    ),
    (
        "factory-plan",
        include_str!("factory-skill-originals-assets/factory-plan/SKILL.md"),
    ),
    (
        "factory-rereview",
        include_str!("factory-skill-originals-assets/factory-rereview/SKILL.md"),
    ),
    (
        "factory-review",
        include_str!("factory-skill-originals-assets/factory-review/SKILL.md"),
    ),
    (
        "factory-self-review",
        include_str!("factory-skill-originals-assets/factory-self-review/SKILL.md"),
    ),
    (
        "factory-triage",
        include_str!("factory-skill-originals-assets/factory-triage/SKILL.md"),
    ),
];

/// One discovered original, owning its name and text. `as_original` gives the borrowed view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct OriginalRecord {
    name: String,
    raw: Cow<'static, str>,
    origin: Origin,
}

impl OriginalRecord {
    pub(super) fn as_original(&self) -> Original<'_> {
        Original {
            name: &self.name,
            raw: self.raw.as_ref(),
            origin: self.origin,
        }
    }
}

/// The local skills root, per `resolveLocalFactorySkillsPath(cwd)`: the first candidate that
/// exists, whatever its file type. Candidates are tried in the oracle's order.
pub(super) fn resolve_local_root(cwd: &Path) -> Option<PathBuf> {
    let public_parent = if cwd.file_name() == Some(OsStr::new("public")) {
        cwd.parent().map(|parent| parent.join("factory-skills"))
    } else {
        None
    };
    [
        Some(cwd.join("src/mastra/factory-skills")),
        Some(cwd.join("src/mastra/public/factory-skills")),
        public_parent,
        Some(cwd.join("public/factory-skills")),
        Some(cwd.join("factory-skills")),
        Some(cwd.join("output/factory-skills")),
    ]
    .into_iter()
    .flatten()
    .find(|candidate| candidate.exists())
}

/// The originals of every directory on the mount, sorted by name in UTF-16 code-unit order (the
/// oracle's default `Array.prototype.sort`).
///
/// Layers merge as `FactorySkillSource.readdir` does: bundled, then local, then code, and the
/// last entry of a name decides whether it is a directory. Each name then resolves as
/// `FactorySkillSource.#layerFor` does: code, then a local `<name>/SKILL.md` that exists (even as
/// a directory or unreadable, which skips the name with no bundled fallback), then bundled.
///
/// Errors reading the local root propagate. A name whose winning SKILL.md cannot be read is skipped.
pub(super) fn discover_originals(
    local_root: Option<&Path>,
    code: &[(&str, &str)],
) -> io::Result<Vec<OriginalRecord>> {
    let mut is_directory: HashMap<String, bool> = BUNDLED
        .iter()
        .map(|(name, _)| ((*name).to_owned(), true))
        .collect();
    if let Some(root) = local_root {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            is_directory.insert(
                entry.file_name().to_string_lossy().into_owned(),
                entry_is_directory(&entry),
            );
        }
    }
    for (name, _) in code {
        is_directory.insert((*name).to_owned(), true);
    }

    let mut names: Vec<String> = is_directory
        .into_iter()
        .filter_map(|(name, directory)| directory.then_some(name))
        .collect();
    names.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));

    Ok(names
        .into_iter()
        .filter_map(|name| read_original(local_root, code, name))
        .collect())
}

/// Resolve one name for a write without loading every other file in the catalog.
pub(super) fn discover_named_original(
    local_root: Option<&Path>,
    name: String,
) -> io::Result<Option<OriginalRecord>> {
    if let Some(root) = local_root {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            if entry.file_name() == name.as_str() {
                if !entry_is_directory(&entry) {
                    return Ok(None);
                }
                break;
            }
        }
    }
    Ok(read_original(local_root, &[], name))
}

fn read_original(
    local_root: Option<&Path>,
    code: &[(&str, &str)],
    name: String,
) -> Option<OriginalRecord> {
    if let Some((_, raw)) = code.iter().find(|(code_name, _)| *code_name == name) {
        return Some(OriginalRecord {
            name,
            raw: Cow::Owned((*raw).to_owned()),
            origin: Origin::Code,
        });
    }
    if let Some(root) = local_root {
        let file = root.join(&name).join("SKILL.md");
        if fs::metadata(&file).is_ok() {
            let bytes = fs::read(&file).ok()?;
            let raw = String::from_utf8(bytes)
                .unwrap_or_else(|error| String::from_utf8_lossy(error.as_bytes()).into_owned());
            return Some(OriginalRecord {
                name,
                raw: Cow::Owned(raw),
                origin: Origin::Folder,
            });
        }
    }
    let (_, raw) = BUNDLED
        .iter()
        .find(|(bundled_name, _)| *bundled_name == name)?;
    Some(OriginalRecord {
        name,
        raw: Cow::Borrowed(raw),
        origin: Origin::Bundled,
    })
}

/// `LocalSkillSource.readdir`'s type: a symlink takes its target's type, and a broken one is a file.
pub(super) fn entry_is_directory(entry: &fs::DirEntry) -> bool {
    match entry.file_type() {
        Ok(file_type) if file_type.is_symlink() => {
            fs::metadata(entry.path()).is_ok_and(|metadata| metadata.is_dir())
        }
        Ok(file_type) => file_type.is_dir(),
        Err(_) => false,
    }
}
