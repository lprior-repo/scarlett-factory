//! Effective skill lookup for a session's workspace: the layer that serves a name, its SKILL.md
//! with any edit override applied, and the `references`, `scripts` and `assets` files it ships.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sqlx::PgPool;

use super::factory_skill_originals::{discover_named_original, entry_is_directory, resolve_local_root};
use super::factory_skill_overrides_read::{
    Kind, OverrideRow, Origin, js_trim, list_overrides, skill_document, validate_skill_markdown,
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

const REPO_SKILL_ROOTS: [&str; 3] = [".mastracode/skills", ".claude/skills", ".agents/skills"];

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

/// Resolve `name` for a session's project and workspace. `None` means the session has no project,
/// so no overrides apply. The workspace's skill folders serve only while its sandbox runs.
pub(super) async fn find_effective_skill(
    pool: &PgPool,
    project: Option<&str>,
    name: &str,
    workspace: Option<&factory_live_sessions::live_sessions::WorkspaceRoot>,
) -> Result<Lookup, LookupError> {
    let edits = match project {
        Some(project) => list_overrides(pool, ORG, project).await?,
        None => Vec::new(),
    };
    let workdir = workspace
        .filter(|workspace| workspace.running)
        .map(|workspace| workspace.working_directory.clone());
    let name = name.to_owned();
    tokio::task::spawn_blocking(move || resolve(&name, &edits, workdir.as_deref())).await?
}

fn resolve(
    name: &str,
    edits: &[OverrideRow],
    workdir: Option<&Path>,
) -> Result<Lookup, LookupError> {
    let cwd = std::env::current_dir()?;
    let root = resolve_local_root(&cwd);
    let edit = edits.iter().find(|row| row.skill_name == name);
    let record = discover_named_original(root.as_deref(), name.to_owned())?;
    let factory_layer = record.is_some() || edits.iter().any(|row| row.skill_name == name);
    let repo = match workdir {
        Some(workdir) => find_repo_skill(workdir, name)?,
        None => RepoSkill::Absent,
    };
    let (raw, folder) = match repo {
        RepoSkill::Unsupported => return Ok(Lookup::Unsupported),
        RepoSkill::Found { .. } if factory_layer => return Ok(Lookup::Unsupported),
        RepoSkill::Found { dir, raw } => (raw, Some(dir)),
        RepoSkill::Absent => match record {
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

/// A skill folder under the workspace's project skill roots.
enum RepoSkill {
    Absent,
    Found { dir: PathBuf, raw: String },
    Unsupported,
}

/// The skill folder named `name` under the project skill roots. Two distinct folders tie on source
/// priority, which the original fails on, so they are left to the original.
fn find_repo_skill(workdir: &Path, name: &str) -> io::Result<RepoSkill> {
    let mut found: Option<(PathBuf, PathBuf, String)> = None;
    for root in REPO_SKILL_ROOTS {
        let base = workdir.join(root);
        if !base.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&base)? {
            let entry = entry?;
            if entry.file_name() != name || !entry_is_directory(&entry) {
                continue;
            }
            let dir = entry.path();
            let raw = match fs::read(dir.join("SKILL.md")) {
                Ok(bytes) => match String::from_utf8(bytes) {
                    Ok(raw) => raw,
                    Err(_) => return Ok(RepoSkill::Unsupported),
                },
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => return Ok(RepoSkill::Unsupported),
            };
            match validate_skill_markdown(name, &raw, &factory_skill_yaml::decode) {
                Err(_) => return Ok(RepoSkill::Unsupported),
                Ok(Some(_)) => continue,
                Ok(None) => {}
            }
            let canonical = fs::canonicalize(&dir)?;
            if let Some((seen, _, _)) = &found {
                if *seen == canonical {
                    continue;
                }
                return Ok(RepoSkill::Unsupported);
            }
            found = Some((canonical, dir, raw));
        }
    }
    Ok(match found {
        Some((_, dir, raw)) => RepoSkill::Found { dir, raw },
        None => RepoSkill::Absent,
    })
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::path::Path;

    use tempfile::tempdir;

    use super::{RepoSkill, find_repo_skill};

    const SKILL: &str = "---\nname: deploy\ndescription: Ship it\n---\nRun the deploy.\n";

    fn write_skill(workdir: &Path, root: &str, raw: &str) -> io::Result<()> {
        let dir = workdir.join(root).join("deploy");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("SKILL.md"), raw)
    }

    #[test]
    fn repo_skill_is_found_under_one_root() -> io::Result<()> {
        let workdir = tempdir()?;
        write_skill(workdir.path(), ".agents/skills", SKILL)?;
        match find_repo_skill(workdir.path(), "deploy")? {
            RepoSkill::Found { dir, raw } => {
                assert_eq!(dir, workdir.path().join(".agents/skills/deploy"));
                assert_eq!(raw, SKILL);
                Ok(())
            }
            _ => Err(io::Error::other("expected the repo skill")),
        }
    }

    #[test]
    fn two_distinct_repo_skills_are_left_to_the_original() -> io::Result<()> {
        let workdir = tempdir()?;
        write_skill(workdir.path(), ".mastracode/skills", SKILL)?;
        write_skill(workdir.path(), ".claude/skills", SKILL)?;
        assert!(matches!(
            find_repo_skill(workdir.path(), "deploy")?,
            RepoSkill::Unsupported
        ));
        Ok(())
    }

    #[test]
    fn invalid_repo_skill_is_not_a_candidate() -> io::Result<()> {
        let workdir = tempdir()?;
        write_skill(
            workdir.path(),
            ".agents/skills",
            "---\nname: other\ndescription: Ship it\n---\nRun the deploy.\n",
        )?;
        assert!(matches!(
            find_repo_skill(workdir.path(), "deploy")?,
            RepoSkill::Absent
        ));
        Ok(())
    }

    #[test]
    fn missing_repo_skill_is_absent() -> io::Result<()> {
        let workdir = tempdir()?;
        assert!(matches!(
            find_repo_skill(workdir.path(), "deploy")?,
            RepoSkill::Absent
        ));
        Ok(())
    }
}
