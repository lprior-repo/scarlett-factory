/// Opts a disposable lab run into the test-only overrides.
pub(crate) fn lab_mode() -> bool {
    std::env::var("SCARLETT_LAB_MODE").as_deref() == Ok("yes")
}

pub async fn shutdown_signal() {
    #[cfg(unix)]
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                () = wait_for_ctrl_c() => {}
                signal = term.recv() => {
                    if signal.is_none() {
                        tracing::warn!("SIGTERM listener closed; waiting for Ctrl-C");
                        wait_for_ctrl_c().await;
                    }
                }
            }
            return;
        }
        Err(error) => tracing::warn!(%error, "Could not install SIGTERM handler; waiting for Ctrl-C"),
    }
    wait_for_ctrl_c().await;
}

async fn wait_for_ctrl_c() {
    if let Err(error) = tokio::signal::ctrl_c().await {
        tracing::error!(%error, "Could not install Ctrl-C handler");
        std::future::pending::<()>().await;
    }
}
