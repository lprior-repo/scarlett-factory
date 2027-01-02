use std::process::ExitCode;

mod trusted_trial;

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().filter(|_| args.next().is_none()).ok_or("usage: trial_manifest MANIFEST.json")?;
    let manifest = trusted_trial::read_manifest(std::path::Path::new(&path))?;
    trusted_trial::freeze(&trusted_trial::connect().await?, &manifest).await?;
    Ok(())
}
