use std::error::Error;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use scarlett_runtime::fleet_workspace::{
    WorkspaceError, WorkspaceRoot, WorkspaceScope, WorkspaceScopes, WriterIdentity,
};
use tempfile::TempDir;

fn identity(work_id: &str) -> WriterIdentity {
    WriterIdentity {
        work_id: work_id.to_owned(),
        owner_id: "owner".to_owned(),
        repo_id: "repo".to_owned(),
        reservation_generation: 1,
        worker_id: Some(format!("worker-{work_id}")),
    }
}

fn fence(
    scopes: &WorkspaceScopes,
    path: &Path,
    work_id: &str,
) -> Result<scarlett_runtime::fleet_workspace::WorkspaceFence, WorkspaceError> {
    scopes.fence("repo", "owner", path, identity(work_id))
}

#[test]
fn path_aliases_share_hierarchical_exclusion_keys() -> Result<(), Box<dyn Error>> {
    let temp = TempDir::new()?;
    let root_path = temp.path().join("workspace");
    let parent = root_path.join("parent");
    let nested = parent.join("nested");
    let sibling = root_path.join("sibling");
    let removed = root_path.join("removed");
    fs::create_dir_all(&nested)?;
    fs::create_dir(&sibling)?;
    fs::create_dir(&removed)?;

    let root = WorkspaceRoot::open(&root_path)?;
    assert_eq!(root.path(), root_path);
    let scope = WorkspaceScope::new("repo", "owner", root)?;
    let scopes = WorkspaceScopes::new(vec![scope])?;

    let parent_writer = fence(&scopes, &parent, "parent")?;
    assert_eq!(parent_writer.checkout(), parent);
    assert!(matches!(
        fence(&scopes, &parent, "same-path"),
        Err(WorkspaceError::Busy)
    ));
    assert!(matches!(
        fence(&scopes, &nested, "nested"),
        Err(WorkspaceError::Busy)
    ));

    let sibling_writer = fence(&scopes, &sibling, "sibling")?;
    assert_eq!(sibling_writer.checkout(), sibling);
    drop(sibling_writer);
    drop(parent_writer);

    let nested_writer = fence(&scopes, &nested, "nested-after-release")?;
    assert_eq!(nested_writer.checkout(), nested);
    drop(nested_writer);

    let lexical_alias = parent.join("nested/../");
    assert!(matches!(
        fence(&scopes, &lexical_alias, "lexical-alias"),
        Err(WorkspaceError::InvalidPath)
    ));

    let symlink_alias = root_path.join("sibling-alias");
    symlink(&sibling, &symlink_alias)?;
    assert!(matches!(
        fence(&scopes, &symlink_alias, "symlink-alias"),
        Err(WorkspaceError::NonCanonical(_))
    ));

    fs::remove_dir_all(&removed)?;
    assert!(matches!(
        fence(&scopes, &removed, "removed"),
        Err(WorkspaceError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound
    ));

    Ok(())
}
