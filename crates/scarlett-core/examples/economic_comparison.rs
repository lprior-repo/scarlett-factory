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
    let usage = "usage: economic_comparison ORG TRIAL";
    let org = args.next().ok_or(usage)?;
    let trial = args.next().ok_or(usage)?;
    if args.next().is_some() { return Err(usage.into()); }
    let report = trusted_trial::report(&trusted_trial::connect().await?, &org, &trial).await?;
    println!("{}", serde_json::json!({"productivity_ratio": report.productivity_ratio,
        "measured_speedup": report.measured_speedup, "quality_equivalent": report.quality_equivalent}));
    Ok(())
}
