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
    let mut args = std::env::args().skip(1);
    let mode = args.next();
    let usage = "usage: cohort_trial capture|report ORG TRIAL";
    let org = args.next().ok_or(usage)?;
    let trial = args.next().ok_or(usage)?;
    if args.next().is_some() { return Err(usage.into()); }
    match mode.as_deref() {
        Some("capture") => trusted_trial::capture(&trusted_trial::connect().await?, &org, &trial).await?,
        Some("report") => {
            let report = trusted_trial::report(&trusted_trial::connect().await?, &org, &trial).await?;
            serde_json::to_writer(std::io::stdout().lock(), &report)?;
            println!();
        }
        _ => return Err(usage.into()),
    }
    Ok(())
}
