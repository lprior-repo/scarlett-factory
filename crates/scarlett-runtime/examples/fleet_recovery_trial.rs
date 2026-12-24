#[path = "fleet_recovery_trial/mod.rs"]
mod trial;

use std::env;

#[tokio::main]
async fn main() {
    if let Err(error) = run().await {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), String> {
    let mut mode = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--smoke" if mode.is_none() => mode = Some((24_u16, "smoke")),
            "--full" if mode.is_none() => mode = Some((400_u16, "full")),
            _ => {
                return Err(format!(
                    "unexpected argument: {arg}; choose --smoke or --full"
                ));
            }
        }
    }
    let (cap, label) = mode.ok_or("choose --smoke or --full")?;
    let receipt = trial::run(cap, label).await?;
    println!(
        "{}",
        serde_json::to_string(&receipt).map_err(|error| error.to_string())?
    );
    eprintln!("fleet_recovery_trial mode={label} cap={cap} complete");
    Ok(())
}
