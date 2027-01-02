use clap::{Parser, Subcommand};
use scarlett_runtime::digital_twin::{campaign, historical, replay};
use std::{path::PathBuf, process::ExitCode};

#[derive(Parser)]
struct Args {
    #[arg(long, default_value_t = 1)]
    seed: u64,
    #[arg(long, default_value = "twin-evidence")]
    output: PathBuf,
    #[command(subcommand)]
    operation: Option<Operation>,
}

#[derive(Subcommand)]
enum Operation {
    Replay { file: PathBuf },
    History { org: String, project: String, incumbent_slots: u16, proposed_slots: u16 },
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let args = Args::parse();
    let report = match args.operation {
        None => campaign(args.seed)?,
        Some(Operation::Replay { file }) => replay(&file)?,
        Some(Operation::History { org, project, incumbent_slots, proposed_slots }) => {
            let url = std::env::var("DATABASE_URL").map_err(|_| "DATABASE_URL is required")?;
            let pool = sqlx::postgres::PgPoolOptions::new().max_connections(1).connect(&url)
                .await.map_err(|_| "cannot connect to historical database")?;
            let result = historical::replay(&pool, &org, &project, incumbent_slots, proposed_slots).await?;
            println!("{}", serde_json::to_string(&result)?);
            return Ok(ExitCode::SUCCESS);
        }
    };
    if report.claim_blocked {
        let saved = report.save(&args.output)?;
        eprintln!("Divergence blocks this claim. Reproduce with replay {}", saved.display());
    }
    println!("{}", serde_json::to_string(&report)?);
    Ok(if report.claim_blocked { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}
