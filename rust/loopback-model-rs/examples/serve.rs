use std::path::{Path, PathBuf};
use std::process::ExitCode;

#[tokio::main]
async fn main() -> ExitCode {
    let fixtures_dir = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures"));
    let fixtures = match loopback_model_rs::Fixtures::load_dir(&fixtures_dir) {
        Ok(fixtures) => fixtures,
        Err(error) => {
            eprintln!("loopback-model-rs: {error}");
            return ExitCode::FAILURE;
        }
    };
    let entry_count = fixtures.entry_count();
    match loopback_model_rs::spawn(fixtures).await {
        Ok((address, _handle)) => {
            println!("loopback-model-rs listening on http://{address} with {entry_count} fixtures");
            std::future::pending::<()>().await;
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("loopback-model-rs: {error}");
            ExitCode::FAILURE
        }
    }
}
