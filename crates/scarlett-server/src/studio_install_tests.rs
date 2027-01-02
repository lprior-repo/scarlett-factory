use super::installed_dioxus_dist_at;
use axum::http::{HeaderMap, Method, StatusCode, Uri};
use std::error::Error;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

#[tokio::test]
async fn activated_release_serves_its_installed_ui() -> Result<(), Box<dyn Error>> {
    let home = tempfile::tempdir()?;
    let root = home.path().join(".local/lib/scarlett-native");
    let release = root.join("release.Ab12Cd34");
    fs::create_dir_all(release.join("ui"))?;
    fs::create_dir_all(release.join("systemd"))?;
    fs::create_dir_all(home.path().join(".config/scarlett"))?;
    fs::write(home.path().join(".config/scarlett/native.env"), "")?;
    for binary in ["scarlett-native", "scarlett-safe-git"] {
        let path = release.join(binary);
        fs::write(&path, "fixture")?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    }
    fs::write(release.join("ui/index.html"), "<main>installed release</main>")?;
    fs::write(release.join("systemd/scarlett-native.service"), "fixture")?;
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/install-service.sh");
    let result = Command::new("bash").arg(script).arg("--activate").arg(&release).env("HOME", home.path()).output()?;
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let executable = fs::canonicalize(root.join("current/scarlett-native"))?;
    let bundle = installed_dioxus_dist_at(&executable).ok_or("installed UI missing")?;
    let ui = crate::spa::UiDist::open(bundle).await?;
    let response = ui.serve(&Method::GET, &Uri::from_static("/"), &HeaderMap::new(), true, false, false).await?.ok_or("UI response missing")?;
    assert_eq!(response.status(), StatusCode::OK);
    let body = axum::body::to_bytes(response.into_body(), 4096).await?;
    assert_eq!(&body[..], b"<main>installed release</main>");
    Ok(())
}
