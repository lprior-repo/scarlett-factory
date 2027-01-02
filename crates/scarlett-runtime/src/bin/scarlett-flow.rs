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
    #[command(about = "Open a run in the browser")]
    OpenRun {
        #[arg(long)]
        base_url: String,
        #[arg(long)]
        project: String,
        #[arg(long)]
        run: String,
        #[arg(long, help = "Print the URL without opening a browser")]
        print: bool,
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

fn run_url(base: &str, project: &str, run: &str) -> Result<url::Url, &'static str> {
    if project.is_empty() || run.is_empty() || project.len() > 512 || run.len() > 512 {
        return Err("Invalid project or run identifier");
    }
    let mut url = url::Url::parse(base).map_err(|_| "Invalid base URL")?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() || !url.username().is_empty() || url.password().is_some() || url.query().is_some() || url.fragment().is_some() {
        return Err("Base URL must be an HTTP origin or path without credentials, query or fragment");
    }
    url.path_segments_mut().map_err(|_| "Invalid base URL")?
        .pop_if_empty().extend(["dioxus", "factories", project, "runs", run]);
    Ok(url)
}

fn open_run(base: &str, project: &str, run: &str, print: bool) -> Result<(), String> {
    let url = run_url(base, project, run).map_err(str::to_owned)?;
    if print {
        writeln!(std::io::stdout().lock(), "{url}").map_err(|error| error.to_string())?;
    } else {
        let status = std::process::Command::new("xdg-open").arg(url.as_str()).status().map_err(|error| error.to_string())?;
        if !status.success() { return Err("Could not open browser".to_owned()); }
    }
    Ok(())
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
        Cmd::OpenRun { base_url, project, run, print } => {
            return match open_run(&base_url, &project, &run, print) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => { eprintln!("{error}"); ExitCode::FAILURE }
            };
        }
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
