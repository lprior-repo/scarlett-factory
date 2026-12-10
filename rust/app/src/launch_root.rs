//! Launch plumbing shared by the native and the comparison builds: the repo
//! root, the native-only switch, the fallback-journal hook and the shutdown signal.

use std::ffi::OsString;
use std::path::PathBuf;

/// The original repo root: the `SCARLETT_PARITY_ORIGINAL_ROOT` override in native-only parity launches, else the compiled-in root.
pub(crate) fn root() -> PathBuf {
    root_for(
        std::env::var_os("SCARLETT_PARITY_ORIGINAL_ROOT"),
        native_only(),
    )
}

/// Native-only parity launch: the `SCARLETT_PARITY_NATIVE_ONLY=yes` mode that the replay wrapper sets.
pub(crate) fn native_only() -> bool {
    std::env::var("SCARLETT_PARITY_NATIVE_ONLY").as_deref() == Ok("yes")
}

fn root_for(override_root: Option<OsString>, parity_only: bool) -> PathBuf {
    if let Some(root) = override_root.filter(|_| parity_only) {
        return PathBuf::from(root);
    }
    PathBuf::from(match option_env!("RUST_ANYTHING_REPO") {
        Some(root) => root,
        None => concat!(env!("CARGO_MANIFEST_DIR"), "/../.."),
    })
}

pub(crate) const FALLBACK_LOG: &str = "RUST_ANYTHING_FALLBACK_LOG";

pub(crate) fn log() -> Option<std::fs::File> {
    let path = std::env::var_os(FALLBACK_LOG)?;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .ok()
}

/// Tells `rust-anything app replay` this build counts its fallbacks, even when it makes none.
pub fn report_fallbacks() {
    let _ = log();
}

/// Ctrl-C or SIGTERM: stop taking requests and finish the open ones.
pub async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("a SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

#[cfg(test)]
mod root_tests {
    use super::root_for;
    use std::ffi::OsString;
    use std::path::PathBuf;

    #[test]
    fn override_is_ignored_outside_native_only_parity_launches() {
        let compiled = root_for(None, false);
        assert_eq!(
            root_for(Some(OsString::from("/lab/original")), false),
            compiled
        );
    }

    #[test]
    fn override_is_honored_in_native_only_parity_launches() {
        assert_eq!(
            root_for(Some(OsString::from("/lab/original")), true),
            PathBuf::from("/lab/original")
        );
    }
}
