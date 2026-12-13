use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use factory_run_start::session::RunBinding;
use factory_sandbox::AllowedRoots;
use serde::Deserialize;
use serde_json::Value;
use sqlx::PgPool;
use tempfile::TempDir;

const MAP_ENV: &str = "SCARLETT_LOCAL_REPOSITORY_MAP";
const GIT_ENV: &str = "SCARLETT_GIT";

pub struct Checkout {
    pub roots: AllowedRoots,
    _workspace: TempDir,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    org_id: String,
    factory_project_id: String,
    #[serde(default)]
    project_repository_id: Option<String>,
    mirror_path: PathBuf,
    revision: String,
}

pub async fn provision(
    pool: &PgPool,
    binding: &RunBinding,
    roots: &AllowedRoots,
) -> Result<Option<Checkout>, String> {
    let scope = sqlx::query_as::<_, (String, String, Value)>(
        "SELECT b.org_id, b.factory_project_id, COALESCE(t.metadata, '{}'::jsonb) \
         FROM factory_run_bindings b \
         JOIN mastra_threads t ON t.id = b.thread_id AND t.\"resourceId\" = b.resource_id \
         WHERE b.id::text = $1 AND b.session_id = $2 AND b.resource_id = $3 \
           AND b.thread_id = $4 AND b.status = 'active'",
    )
    .bind(&binding.id)
    .bind(&binding.session_id)
    .bind(&binding.resource_id)
    .bind(&binding.thread_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("repository checkout binding lookup failed: {error}"))?
    .ok_or_else(|| "repository checkout requires the matching active run binding".to_owned())?;

    let (org_id, project_id, metadata) = scope;
    if binding.resource_id == binding.session_id {
        return Ok(None);
    }
    if project_id != binding.resource_id {
        return Err("repository checkout project scope changed".to_owned());
    }
    let repository_id = metadata
        .get("factoryProjectRepositoryId")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());
    if let Some(repository_id) = repository_id {
        let linked = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM factory_project_repositories r \
             JOIN factory_project_source_control_connections c ON c.id::text = r.connection_id \
             JOIN factory_projects p ON p.id::text = c.factory_project_id \
             WHERE r.id::text = $1 AND c.factory_project_id = $2 \
               AND p.org_id = $3)",
        )
        .bind(repository_id)
        .bind(&project_id)
        .bind(&org_id)
        .fetch_one(pool)
        .await
        .map_err(|error| format!("repository checkout link lookup failed: {error}"))?;
        if !linked {
            return Err("repository checkout link is outside the bound project".to_owned());
        }
    }
    let session_scope = sqlx::query_as::<_, (String, String, Option<String>)>(
        "SELECT org_id, factory_project_id, project_repository_id \
         FROM source_control_sessions WHERE session_id = $1",
    )
    .bind(&binding.session_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("repository checkout session scope lookup failed: {error}"))?;
    if let Some((session_org, session_project, session_repository)) = session_scope
        && (session_org != org_id
            || session_project != project_id
            || session_repository.as_deref() != repository_id)
    {
        return Err("repository checkout session is outside the bound link scope".to_owned());
    }

    let Some(map_path) = std::env::var_os(MAP_ENV) else {
        return if repository_id.is_some() {
            Err(format!(
                "{MAP_ENV} must point to the trusted local repository map"
            ))
        } else {
            Ok(None)
        };
    };
    let map_path = PathBuf::from(map_path);
    let temp_root = roots.temp.clone();
    let repository_id = repository_id.map(str::to_owned);
    tokio::task::spawn_blocking(move || {
        let mapping = load_mapping(map_path, &org_id, &project_id, repository_id.as_deref())?;
        provision_workspace(mapping, temp_root)
    })
    .await
    .map_err(|error| format!("repository checkout worker failed: {error}"))?
    .map(Some)
}

fn load_mapping(
    map_path: PathBuf,
    org_id: &str,
    project_id: &str,
    repository_id: Option<&str>,
) -> Result<Mapping, String> {
    if !map_path.is_absolute() {
        return Err(format!("{MAP_ENV} must be an absolute path"));
    }
    let bytes =
        fs::read(map_path).map_err(|error| format!("repository map read failed: {error}"))?;
    let mappings: Vec<Mapping> = serde_json::from_slice(&bytes)
        .map_err(|error| format!("repository map is invalid: {error}"))?;
    let mut matching = mappings.into_iter().filter(|mapping| {
        mapping.org_id == org_id
            && mapping.factory_project_id == project_id
            && mapping.project_repository_id.as_deref() == repository_id
    });
    let mapping = matching.next().ok_or_else(|| {
        "no trusted local repository mirror is mapped for this exact project scope".to_owned()
    })?;
    if matching.next().is_some() {
        return Err("repository map contains duplicate entries for this exact scope".to_owned());
    }
    Ok(mapping)
}

fn provision_workspace(mapping: Mapping, temp_root: PathBuf) -> Result<Checkout, String> {
    validate_revision(&mapping.revision)?;
    if !mapping.mirror_path.is_absolute() {
        return Err("trusted repository mirror must be an absolute local directory".to_owned());
    }
    let mirror = mapping
        .mirror_path
        .canonicalize()
        .map_err(|error| format!("trusted repository mirror is unavailable: {error}"))?;
    if !mirror.is_dir() {
        return Err("trusted repository mirror must be an absolute local directory".to_owned());
    }
    let parent = temp_root
        .canonicalize()
        .map_err(|error| format!("configured private temp root is unavailable: {error}"))?;
    if !parent.is_dir() {
        return Err("configured private temp root must be a directory".to_owned());
    }
    let workspace = tempfile::Builder::new()
        .prefix("scarlett-run-")
        .rand_bytes(16)
        .tempdir_in(&parent)
        .map_err(|error| format!("private repository workspace creation failed: {error}"))?;
    set_private_permissions(workspace.path())?;
    let checkout_path = workspace.path().join("repository");
    let git = git_executable()?;
    let home = workspace.path().join("home");
    fs::create_dir(&home).map_err(|error| format!("private git home creation failed: {error}"))?;
    set_private_permissions(&home)?;
    let bare = run_git(
        &git,
        &home,
        &[
            "--git-dir",
            &mirror.to_string_lossy(),
            "rev-parse",
            "--is-bare-repository",
        ],
    )?;
    if bare.trim() != "true" {
        return Err("trusted repository source must be a bare local mirror".to_owned());
    }
    let object_format = run_git(
        &git,
        &home,
        &[
            "--git-dir",
            &mirror.to_string_lossy(),
            "rev-parse",
            "--show-object-format",
        ],
    )?;
    let object_format = object_format.trim();
    if !matches!(object_format, "sha1" | "sha256") {
        return Err("trusted repository mirror uses an unsupported object format".to_owned());
    }
    run_git(
        &git,
        &home,
        &[
            "clone",
            "--no-local",
            "--no-checkout",
            "--no-hardlinks",
            "--no-recurse-submodules",
            "--",
            &mirror.to_string_lossy(),
            &checkout_path.to_string_lossy(),
        ],
    )?;
    sanitize_clone_config(&checkout_path, object_format)?;
    let object_type = run_git(
        &git,
        &home,
        &[
            "-C",
            &checkout_path.to_string_lossy(),
            "cat-file",
            "-t",
            &mapping.revision,
        ],
    )?;
    if object_type.trim() != "commit" {
        return Err("repository revision must identify a commit object".to_owned());
    }
    run_git(
        &git,
        &home,
        &[
            "-C",
            &checkout_path.to_string_lossy(),
            "checkout",
            "--detach",
            "--force",
            "--no-recurse-submodules",
            &mapping.revision,
        ],
    )?;
    let temp_path = workspace.path().join("temp");
    fs::create_dir(&temp_path)
        .map_err(|error| format!("private sandbox temp creation failed: {error}"))?;
    set_private_permissions(&temp_path)?;
    Ok(Checkout {
        roots: AllowedRoots {
            worktree: checkout_path,
            temp: temp_path,
        },
        _workspace: workspace,
    })
}

fn sanitize_clone_config(checkout_path: &Path, object_format: &str) -> Result<(), String> {
    let config = checkout_path.join(".git").join("config");
    let metadata = fs::symlink_metadata(&config)
        .map_err(|error| format!("cloned repository config is unavailable: {error}"))?;
    if !metadata.file_type().is_file() {
        return Err("cloned repository config is not a regular file".to_owned());
    }
    let repository_format = if object_format == "sha256" { "1" } else { "0" };
    let object_format_config = if object_format == "sha256" {
        "[extensions]\n\tobjectFormat = sha256\n"
    } else {
        ""
    };
    fs::write(
        config,
        format!("[core]\n\trepositoryformatversion = {repository_format}\n\tfilemode = true\n\tbare = false\n\tlogallrefupdates = true\n{object_format_config}"),
    )
    .map_err(|error| format!("cloned repository config could not be sanitized: {error}"))
}

fn validate_revision(revision: &str) -> Result<(), String> {
    if matches!(revision.len(), 40 | 64) && revision.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err("repository revision must be a full 40 or 64 character commit hash".to_owned())
    }
}

fn git_executable() -> Result<PathBuf, String> {
    let configured = std::env::var_os(GIT_ENV).map(PathBuf::from);
    let path = configured.unwrap_or_else(|| PathBuf::from("/usr/bin/git"));
    if !path.is_absolute() || !path.is_file() {
        return Err(format!("{GIT_ENV} must name an absolute git executable"));
    }
    path.canonicalize()
        .map_err(|error| format!("git executable is unavailable: {error}"))
}

fn run_git(git: &Path, home: &Path, args: &[&str]) -> Result<String, String> {
    let mut command = Command::new(git);
    command
        .args(args)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_CONFIG_COUNT", "2")
        .env("GIT_CONFIG_KEY_0", "core.hooksPath")
        .env("GIT_CONFIG_VALUE_0", "/dev/null")
        .env("GIT_CONFIG_KEY_1", "submodule.recurse")
        .env("GIT_CONFIG_VALUE_1", "false");
    let output = command
        .output()
        .map_err(|error| format!("local git operation failed to start: {error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        Err(format!("local git operation failed: {message}"))
    }
}

fn set_private_permissions(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("private workspace permissions could not be set: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::error::Error;

    #[test]
    fn revision_requires_a_full_commit_hash() {
        assert!(validate_revision(&"a".repeat(40)).is_ok());
        assert!(validate_revision(&"b".repeat(64)).is_ok());
        assert!(validate_revision("main").is_err());
        assert!(validate_revision(&"a".repeat(39)).is_err());
    }

    #[test]
    fn only_one_exact_repository_scope_can_match() -> Result<(), Box<dyn Error>> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("map.json");
        let entry = json!({"org_id":"local", "factory_project_id":"a", "project_repository_id":"link",
            "mirror_path":"/mirror.git", "revision":"a".repeat(40)});
        fs::write(&path, json!([entry]).to_string())?;
        let select = |org, project, link| load_mapping(path.clone(), org, project, link);
        assert_eq!(select("local", "a", Some("link"))?.revision, "a".repeat(40));
        for (org, project, link) in [
            ("other", "a", Some("link")),
            ("local", "b", Some("link")),
            ("local", "a", None),
            ("local", "a", Some("other")),
        ] {
            assert!(select(org, project, link).is_err());
        }
        fs::write(&path, json!([entry, entry]).to_string())?;
        assert!(select("local", "a", Some("link")).is_err());
        Ok(())
    }

    #[test]
    fn local_clone_is_pinned_to_the_configured_commit() -> Result<(), Box<dyn Error>> {
        let temp = tempfile::tempdir()?;
        let seed = temp.path().join("seed");
        let mirror = temp.path().join("trusted.git");
        let workspaces = temp.path().join("private-temp");
        fs::create_dir(&workspaces)?;
        let git = git_executable()?;
        let run = |args: &[&str]| run_git(&git, temp.path(), args);
        let path = seed.to_str().ok_or("utf8 path")?;
        run(&["init", "-q", path])?;
        run(&["-C", path, "config", "user.name", "Fixture"])?;
        run(&[
            "-C",
            path,
            "config",
            "user.email",
            "fixture@example.invalid",
        ])?;
        fs::write(seed.join("value.txt"), "pinned")?;
        run(&["-C", path, "add", "value.txt"])?;
        run(&["-C", path, "commit", "-qm", "fixture"])?;
        let revision = run(&["-C", path, "rev-parse", "HEAD"])?;
        run(&["-C", path, "tag", "-a", "tag", "-m", "tag"])?;
        let tag = run(&["-C", path, "rev-parse", "tag"])?;
        fs::write(seed.join("value.txt"), "newer")?;
        run(&["-C", path, "commit", "-qam", "newer"])?;
        run(&[
            "clone",
            "--bare",
            "--no-local",
            path,
            mirror.to_str().ok_or("utf8 path")?,
        ])?;
        let mut mapping = Mapping {
            org_id: "org".into(),
            factory_project_id: "project".into(),
            project_repository_id: Some("link".into()),
            mirror_path: mirror,
            revision: revision.trim().to_owned(),
        };
        let checkout = provision_workspace(mapping.clone(), workspaces.clone())?;
        assert_eq!(
            fs::read_to_string(checkout.roots.worktree.join("value.txt"))?,
            "pinned"
        );
        drop(checkout);
        assert_eq!(fs::read_dir(&workspaces)?.count(), 0);
        for invalid in [tag.trim().to_owned(), "0".repeat(40)] {
            mapping.revision = invalid;
            assert!(provision_workspace(mapping.clone(), workspaces.clone()).is_err());
            assert_eq!(fs::read_dir(&workspaces)?.count(), 0);
        }
        Ok(())
    }
}
