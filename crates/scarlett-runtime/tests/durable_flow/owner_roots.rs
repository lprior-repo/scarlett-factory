use scarlett_runtime::flow::{owner, steps::workspace::Workspaces};
use sqlx::PgPool;
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
};

type Test = Result<(), Box<dyn std::error::Error>>;

async fn spaces(
    pool: &PgPool,
    root: PathBuf,
    source: Option<PathBuf>,
) -> Result<Workspaces, sqlx::Error> {
    owner::install(pool).await?;
    Workspaces::new(
        pool.to_owned(),
        "build-a".into(),
        "roots".into(),
        root,
        source,
    )
    .await
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore]
async fn existing_root_permissions_are_preserved() -> Test {
    let db = super::fixture().await?;
    let root = tempfile::tempdir()?;
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o755))?;
    spaces(&db.pool, root.path().to_owned(), None).await?;
    assert_eq!(
        fs::metadata(root.path())?.permissions().mode() & 0o777,
        0o755
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore]
async fn symlinked_root_parent_is_rejected() -> Test {
    let db = super::fixture().await?;
    let temp = tempfile::tempdir()?;
    let target = temp.path().join("target");
    let parent = temp.path().join("parent");
    fs::create_dir(&target)?;
    symlink(&target, &parent)?;
    let root = parent.join("root");
    assert!(spaces(&db.pool, root, None).await.is_err());
    assert!(!target.join("root").exists());
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore]
async fn source_nested_inside_root_is_rejected() -> Test {
    let db = super::fixture().await?;
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("root");
    let source = root.join("source");
    fs::create_dir_all(&source)?;
    assert!(spaces(&db.pool, root, Some(source)).await.is_err());
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore]
async fn root_nested_inside_source_is_rejected() -> Test {
    let db = super::fixture().await?;
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    let root = source.join("root");
    fs::create_dir_all(&root)?;
    assert!(spaces(&db.pool, root, Some(source)).await.is_err());
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore]
async fn source_is_unchanged_by_workspace_initialization() -> Test {
    let db = super::fixture().await?;
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    let nested = source.join("nested");
    fs::create_dir(&source)?;
    fs::create_dir(&nested)?;
    fs::write(source.join("input.txt"), b"source data")?;
    fs::write(nested.join("nested.txt"), b"nested data")?;
    fs::set_permissions(&source, fs::Permissions::from_mode(0o755))?;
    let source_mode = fs::metadata(&source)?.permissions().mode() & 0o777;
    let input = fs::read(source.join("input.txt"))?;
    let nested_input = fs::read(nested.join("nested.txt"))?;
    let root = temp.path().join("root");
    spaces(&db.pool, root, Some(source.clone())).await?;
    assert_eq!(
        fs::metadata(&source)?.permissions().mode() & 0o777,
        source_mode
    );
    assert_eq!(fs::read(source.join("input.txt"))?, input);
    assert_eq!(fs::read(nested.join("nested.txt"))?, nested_input);
    assert!(!source.join("root").exists());
    Ok(())
}
