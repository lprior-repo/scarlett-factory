//! Effective skill lookup for a session's workspace: the layer that serves a name, its SKILL.md
//! with any edit override applied, and the `references`, `scripts` and `assets` files it ships.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::Value;
use sqlx::PgPool;

use super::factory_skill_originals::{discover_named_original, resolve_local_root};
use super::factory_skill_overrides_read::{
    Kind, OverrideRow, Origin, js_trim, list_overrides, skill_document,
};
use super::factory_skill_yaml;

const ORG: &str = "local";

/// Names whose visibility depends on the session context, which this lookup does not model. A
/// miss for these is left to the original.
const REVIEW_ONLY: [&str; 5] = [
    "factory-review",
    "factory-rereview",
    "factory-self-review",
    "factory-gitlab-review",
    "factory-gitlab-rereview",
];

const SUBDIRS: [&str; 3] = ["references", "scripts", "assets"];

/// The skill as `formatSkillActivation` reads it.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct EffectiveSkill {
    pub(super) name: String,
    pub(super) instructions: String,
    pub(super) references: Vec<String>,
    pub(super) scripts: Vec<String>,
    pub(super) assets: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Lookup {
    Found(EffectiveSkill),
    /// No layer serves the name, or its `user-invocable` is `false`.
    NotFound,
    /// The answer needs the original frontmatter parser or a context this lookup does not model.
    Unsupported,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum LookupError {
    #[error(transparent)]
    Database(#[from] sqlx::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Join(#[from] tokio::task::JoinError),
}

/// Resolve `name` for a session's project. `None` means the session has no project, so no
/// overrides apply.
pub(super) async fn find_effective_skill(
    pool: &PgPool,
    project: Option<&str>,
    name: &str,
) -> Result<Lookup, LookupError> {
    let edits = match project {
        Some(project) => list_overrides(pool, ORG, project).await?,
        None => Vec::new(),
    };
    let name = name.to_owned();
    tokio::task::spawn_blocking(move || resolve(&name, &edits)).await?
}

fn resolve(name: &str, edits: &[OverrideRow]) -> Result<Lookup, LookupError> {
    let cwd = std::env::current_dir()?;
    let root = resolve_local_root(&cwd);
    let edit = edits.iter().find(|row| row.skill_name == name);
    let record = discover_named_original(root.as_deref(), name.to_owned())?;
    let (raw, folder) = match record {
        Some(record) => {
            let original = record.as_original();
            let raw = match edit {
                Some(row) if row.kind == Kind::Edit => row.content.clone(),
                _ => original.raw.to_owned(),
            };
            let folder = match (original.origin, root.as_deref()) {
                (Origin::Folder, Some(root)) => Some(root.join(name)),
                _ => None,
            };
            (raw, folder)
        }
        None => match edits
            .iter()
            .find(|row| row.skill_name == name && row.kind == Kind::Created)
        {
            Some(row) => (row.content.clone(), None),
            None if REVIEW_ONLY.contains(&name) => return Ok(Lookup::Unsupported),
            None => return Ok(Lookup::NotFound),
        },
    };

    let Some((data, instructions)) = skill_document(&raw, &factory_skill_yaml::decode) else {
        return Ok(Lookup::Unsupported);
    };
    let Some(skill_name) = data.get("name").and_then(Value::as_str) else {
        return Ok(Lookup::Unsupported);
    };
    if data.get("user-invocable") == Some(&Value::Bool(false)) {
        return Ok(Lookup::NotFound);
    }
    let [references, scripts, assets] = match folder {
        Some(dir) => subdir_files(&dir)?,
        None => [Vec::new(), Vec::new(), Vec::new()],
    };
    Ok(Lookup::Found(EffectiveSkill {
        name: skill_name.to_owned(),
        instructions,
        references,
        scripts,
        assets,
    }))
}

/// The files under each of `references`, `scripts` and `assets`, relative to that subdirectory,
/// sorted in UTF-16 code-unit order. Symbolic links are not followed.
fn subdir_files(skill_dir: &Path) -> io::Result<[Vec<String>; 3]> {
    let mut out: [Vec<String>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    for (index, subdir) in SUBDIRS.iter().enumerate() {
        let base = skill_dir.join(subdir);
        if fs::metadata(&base).is_ok_and(|meta| meta.is_dir()) {
            walk(&base, &base, &mut out[index])?;
            out[index].sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        }
    }
    Ok(out)
}

fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            walk(base, &path, out)?;
        } else if file_type.is_file() {
            let relative = path.strip_prefix(base).unwrap_or(&path);
            out.push(
                relative
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/"),
            );
        }
    }
    Ok(())
}

/// `formatSkillActivation`: the instructions followed by each non-empty file section.
fn activation(skill: &EffectiveSkill) -> String {
    let mut text = skill.instructions.clone();
    for (heading, prefix, files) in [
        ("References", "references", &skill.references),
        ("Scripts", "scripts", &skill.scripts),
        ("Assets", "assets", &skill.assets),
    ] {
        if !files.is_empty() {
            text.push_str(&format!("\n\n## {heading}"));
            for file in files {
                text.push_str(&format!("\n- {prefix}/{file}"));
            }
        }
    }
    text
}

/// The text a skill invocation sends: the activation with any trimmed arguments appended.
pub(super) fn invocation_contents(skill: &EffectiveSkill, arguments: Option<&str>) -> String {
    let mut text = activation(skill);
    if let Some(arguments) = arguments.map(js_trim).filter(|value| !value.is_empty()) {
        text.push_str(&format!("\n\nARGUMENTS: {arguments}"));
    }
    js_trim(&text).to_owned()
}

/// `formatSkillMessage`: the `<skill>` envelope a skill invocation sends.
pub(super) fn invocation_message(name: &str, contents: &str) -> String {
    format!(
        "<skill name=\"{name}\">\n{}\n</skill>",
        contents.replace("</skill>", "&lt;/skill&gt;")
    )
}
