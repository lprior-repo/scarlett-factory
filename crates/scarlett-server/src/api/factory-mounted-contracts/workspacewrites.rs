use super::*;

#[path = "workspaceregistry.rs"]
mod registry;

async fn mapped(native_only: bool, flag: Option<&str>, writable: bool) -> TestResult<Native> {
    let mut native = Native::new().await?;
    let (mirror, pin) = seed_git(native.temp.path())?;
    native.mapping(&mirror, &pin, ROW)?;
    let path = native.temp.path().join("operator-map.json");
    let mut mapping: Value = serde_json::from_slice(&fs::read(&path)?)?;
    mapping[0]["writable"] = json!(writable);
    fs::write(&path, serde_json::to_vec(&mapping)?)?;
    native.storage.session_workspace_map = Some(Arc::new(Mappings::load_with_policy(
        &path,
        native_only,
        flag,
    )?));
    Ok(native)
}
