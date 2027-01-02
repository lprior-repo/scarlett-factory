use clap::{Parser, Subcommand};
use scarlett_core::flow::{Window, compute_flow};
#[path = "scarlett-flow/commands.rs"]
mod commands;
use scarlett_runtime::flow::{StoreError, connect, load, render};
use std::io::Write;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "scarlett-flow",
    about = "Run, inspect and control Scarlett workflows and report Factory project metrics"
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    #[command(
        about = "Print run success, flow time, velocity, load, dwell, efficiency and the constraint"
    )]
    Report {
        #[arg(long, help = "Organisation id")]
        org: String,
        #[arg(long, help = "Factory project id")]
        project: String,
        #[arg(long, default_value_t = 24, help = "Window length in hours")]
        hours: u32,
        #[arg(long, help = "Print JSON instead of text")]
        json: bool,
        #[arg(
            long,
            env = "DATABASE_URL",
            hide_env_values = true,
            help = "Postgres connection URL"
        )]
        database_url: String,
    },
    #[command(flatten)]
    Engine(commands::Command),
}

async fn run(
    org: &str,
    project: &str,
    hours: u32,
    json: bool,
    database_url: &str,
) -> Result<String, StoreError> {
    let pool = connect(database_url).await?;
    let loaded = load(&pool, org, project).await?;
    let until_ms = chrono::Utc::now().timestamp_millis();
    let span = i64::from(hours).saturating_mul(3_600_000);
    let window = Window {
        since_ms: until_ms.saturating_sub(span),
        until_ms,
    };
    let report = compute_flow(&loaded.boards, &loaded.cards, &loaded.runs, window);
    Ok(render(&report, &loaded.malformed, json))
}

#[tokio::main]
async fn main() -> ExitCode {
    let result = execute().await;
    if let Err(error) = scarlett_runtime::background::drain(std::time::Duration::from_secs(10)).await {
        eprintln!("Workflow shutdown: {error}");
        return ExitCode::FAILURE;
    }
    result
}

async fn execute() -> ExitCode {
    let (org, project, hours, json, database_url) = match Cli::parse().command {
        Cmd::Report {
            org,
            project,
            hours,
            json,
            database_url,
        } => (org, project, hours, json, database_url),
        Cmd::Engine(command) => {
            let compare = matches!(command, commands::Command::Compare { .. });
            return match commands::execute(command).await {
                Ok(value) => {
                    let _ = writeln!(std::io::stdout().lock(), "{value}");
                    if compare && value["matched"] != true {
                        ExitCode::from(2)
                    } else {
                        ExitCode::SUCCESS
                    }
                }
                Err(error) => {
                    let _ = writeln!(std::io::stderr().lock(), "{error}");
                    ExitCode::FAILURE
                }
            };
        }
    };
    match run(&org, &project, hours, json, &database_url).await {
        Ok(text) => {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{}", text.trim_end());
            ExitCode::SUCCESS
        }
        Err(e) => {
            let mut err = std::io::stderr().lock();
            let _ = writeln!(err, "{e}");
            match e {
                StoreError::Unavailable { .. } => ExitCode::from(3),
                StoreError::InvalidUrl => ExitCode::from(2),
                StoreError::Query(_) => ExitCode::from(1),
            }
        }
    }
}
