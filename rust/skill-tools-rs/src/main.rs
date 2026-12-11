use std::net::TcpListener;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};
use skill_eval_viewer::render_page;
use skill_tools::aggregate::{aggregate, render_markdown};
use skill_tools::improve::propose_description;
use skill_tools::package::package_skill;
use skill_tools::planner::{self, PlannerCommand};
use skill_tools::pyval::{dumps_pretty, sort_keys};
use skill_tools::redqueen::{self, RedQueenCommand};
use skill_tools::report::write_report;
use skill_tools::review::{collect_data, serve};
use skill_tools::run_eval::{RunEvalArgs, run_evals};
use skill_tools::run_loop::{LoopArgs, optimize};
use skill_tools::rust_clean::{self, default_reaper};
use skill_tools::trust_scan::{Marker, scan_paths};
use skill_tools::util::{
    expand_user, parse_skill_md, read_json, resolve, skill_md_path, write_json, write_text,
};
use skill_tools::validate::validate_skill;
use skill_tools::verus_eval::validate_suite;

#[derive(Parser)]
#[command(name = "skill-tools", about = "Native Factory skill helper tools")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, ValueEnum)]
enum Mode {
    Both,
    WithSkill,
    WithoutSkill,
    OldSkill,
    NewSkill,
}

impl Mode {
    fn as_config(&self) -> &'static str {
        match self {
            Mode::Both => "both",
            Mode::WithSkill => "with_skill",
            Mode::WithoutSkill => "without_skill",
            Mode::OldSkill => "old_skill",
            Mode::NewSkill => "new_skill",
        }
    }
}

#[derive(Subcommand)]
enum Command {
    Validate {
        #[arg(required = true)]
        skill_paths: Vec<PathBuf>,
        #[arg(long)]
        quiet: bool,
    },
    Package {
        skill_path: PathBuf,
        #[arg(short, long, default_value = "dist")]
        output_dir: PathBuf,
    },
    RunEval {
        skill_path: PathBuf,
        #[arg(long, default_value = "evals/evals.json")]
        evals: PathBuf,
        #[arg(long)]
        workspace: Option<PathBuf>,
        #[arg(long, default_value_t = 1)]
        iteration: u32,
        #[arg(long, value_enum, default_value = "both")]
        mode: Mode,
        #[arg(long)]
        configuration: Vec<String>,
        #[arg(long, default_value_t = 1)]
        runs: u32,
        #[arg(long)]
        command_template: Option<String>,
        #[arg(long)]
        baseline_skill_path: Option<String>,
        #[arg(long, default_value = "")]
        model: String,
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        #[arg(long)]
        trigger_regex: Option<String>,
        #[arg(long)]
        manual: bool,
    },
    AggregateBenchmark {
        workspace: PathBuf,
        #[arg(long)]
        output_json: Option<PathBuf>,
        #[arg(long)]
        output_md: Option<PathBuf>,
    },
    GenerateReport {
        results_json: PathBuf,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    ImproveDescription {
        skill_path: PathBuf,
        #[arg(long)]
        results: Option<PathBuf>,
        #[arg(long)]
        command_template: Option<String>,
        #[arg(long, default_value = "")]
        model: String,
        #[arg(long, default_value_t = 1024)]
        max_length: usize,
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        #[arg(long)]
        output: Option<PathBuf>,
    },
    RunLoop {
        skill_path: PathBuf,
        evals: PathBuf,
        #[arg(long)]
        workspace: Option<PathBuf>,
        #[arg(long, default_value_t = 3)]
        iterations: u32,
        #[arg(long, default_value_t = 0.7)]
        train_ratio: f64,
        #[arg(long)]
        command_template: Option<String>,
        #[arg(long)]
        improver_command_template: Option<String>,
        #[arg(long)]
        trigger_regex: Option<String>,
        #[arg(long, default_value = "")]
        model: String,
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        #[arg(long, default_value_t = 1024)]
        max_length: usize,
        #[arg(long)]
        apply: bool,
    },
    GenerateReview {
        workspace: PathBuf,
        #[arg(long, default_value = "")]
        skill_name: String,
        #[arg(long, default_value = "review.html")]
        output: PathBuf,
        #[arg(long = "static")]
        static_only: bool,
        #[arg(long, default_value_t = 8765)]
        port: u16,
        #[arg(long)]
        open: bool,
    },
    CheckEvalSuite {
        eval_file: PathBuf,
        #[arg(long)]
        root: Option<PathBuf>,
    },
    TrustScan {
        paths: Vec<PathBuf>,
        #[arg(long, num_args = 1..)]
        changed: Vec<PathBuf>,
        #[arg(long, num_args = 1..)]
        closure: Vec<PathBuf>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        no_fail: bool,
    },
    Planner {
        #[command(subcommand)]
        command: Option<PlannerCommand>,
    },
    #[command(name = "redqueen")]
    RedQueen {
        #[command(subcommand)]
        command: RedQueenCommand,
    },
    RustClean {
        #[arg(long, default_value = "/")]
        root: PathBuf,
        #[arg(long, default_value_t = 1, allow_negative_numbers = true)]
        age_days: i64,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        skip_protected_report: bool,
        #[arg(long)]
        reaper: Option<PathBuf>,
    },
}

fn fail(error: impl std::fmt::Display) -> u8 {
    eprintln!("ERROR: {error}");
    1
}

fn run(cli: Cli) -> anyhow::Result<u8> {
    match cli.command {
        Command::Validate { skill_paths, quiet } => {
            let mut failed = false;
            for skill_path in &skill_paths {
                let errors = validate_skill(skill_path)?;
                if !errors.is_empty() {
                    failed = true;
                    for error in errors {
                        eprintln!("ERROR {}: {error}", skill_path.display());
                    }
                    continue;
                }
                if !quiet {
                    println!(
                        "OK: {} validated",
                        parse_skill_md(&skill_md_path(skill_path))?.name
                    );
                }
            }
            Ok(u8::from(failed))
        }
        Command::Package {
            skill_path,
            output_dir,
        } => Ok(match package_skill(&skill_path, &output_dir) {
            Ok(archive) => {
                println!("Created {}", archive.display());
                0
            }
            Err(error) => fail(error),
        }),
        Command::RunEval {
            skill_path,
            evals,
            workspace,
            iteration,
            mode,
            configuration,
            runs,
            command_template,
            baseline_skill_path,
            model,
            timeout,
            trigger_regex,
            manual,
        } => {
            let args = RunEvalArgs {
                skill_path,
                evals,
                workspace,
                iteration,
                mode: mode.as_config().to_string(),
                configuration,
                runs,
                command_template,
                baseline_skill_path,
                model,
                timeout,
                trigger_regex,
                manual,
            };
            Ok(match run_evals(&args) {
                Ok(summary) => {
                    println!(
                        "Wrote eval artifacts to {}/iteration-{}",
                        summary["workspace"].as_str().unwrap_or(""),
                        summary["iteration"]
                    );
                    println!("Runs: {}", summary["runs"].as_array().map_or(0, Vec::len));
                    0
                }
                Err(error) => fail(error),
            })
        }
        Command::AggregateBenchmark {
            workspace,
            output_json,
            output_md,
        } => {
            let root = resolve(&expand_user(&workspace));
            let json_path = output_json.unwrap_or_else(|| root.join("benchmark.json"));
            let md_path = output_md.unwrap_or_else(|| root.join("benchmark.md"));
            let written = aggregate(&root).and_then(|data| {
                write_json(&json_path, &data)?;
                write_text(&md_path, &render_markdown(&data))
            });
            Ok(match written {
                Ok(()) => {
                    println!("Wrote {}", json_path.display());
                    println!("Wrote {}", md_path.display());
                    0
                }
                Err(error) => fail(error),
            })
        }
        Command::GenerateReport {
            results_json,
            output,
        } => {
            let output = output.unwrap_or_else(|| results_json.with_extension("html"));
            Ok(
                match read_json(&results_json).and_then(|data| write_report(&data, &output)) {
                    Ok(_) => {
                        println!("Wrote {}", output.display());
                        0
                    }
                    Err(error) => fail(error),
                },
            )
        }
        Command::ImproveDescription {
            skill_path,
            results,
            command_template,
            model,
            max_length,
            timeout,
            output,
        } => {
            let Some(template) = command_template.or_else(|| {
                std::env::var("SKILL_WRITER_MODEL_CMD")
                    .ok()
                    .filter(|value| !value.is_empty())
            }) else {
                return Ok(fail(
                    "no improver command configured; pass --command-template or set SKILL_WRITER_MODEL_CMD",
                ));
            };
            let evidence = match results {
                Some(path) => match read_json(&path) {
                    Ok(loaded) if loaded.is_object() => loaded,
                    Ok(_) => return Ok(fail("--results must point to a JSON object")),
                    Err(error) => return Ok(fail(error)),
                },
                None => json!({}),
            };
            Ok(
                match propose_description(
                    &skill_path,
                    &evidence,
                    &template,
                    max_length,
                    &model,
                    timeout,
                ) {
                    Ok(proposal) => {
                        if let Some(path) = output
                            && let Err(error) = write_json(&path, &proposal.to_value())
                        {
                            return Ok(fail(error));
                        }
                        println!("{}", proposal.new_description);
                        0
                    }
                    Err(error) => fail(error),
                },
            )
        }
        Command::RunLoop {
            skill_path,
            evals,
            workspace,
            iterations,
            train_ratio,
            command_template,
            improver_command_template,
            trigger_regex,
            model,
            timeout,
            max_length,
            apply,
        } => {
            let args = LoopArgs {
                skill_path,
                evals,
                workspace,
                iterations,
                train_ratio,
                command_template,
                improver_command_template,
                trigger_regex,
                model,
                timeout,
                max_length,
                apply,
            };
            Ok(match optimize(&args) {
                Ok(result) => {
                    println!(
                        "Best description: {}",
                        result["final_description"].as_str().unwrap_or("")
                    );
                    println!("Wrote {}", result["result_path"].as_str().unwrap_or(""));
                    println!("Wrote {}", result["report_path"].as_str().unwrap_or(""));
                    if result["applied"] != Value::Bool(true) {
                        println!("Not applied. Re-run with --apply to update SKILL.md.");
                    }
                    0
                }
                Err(error) => fail(error),
            })
        }
        Command::GenerateReview {
            workspace,
            skill_name,
            output,
            static_only,
            port,
            open,
        } => {
            let workspace = resolve(&expand_user(&workspace));
            let output = resolve(&expand_user(&output));
            let page = collect_data(&workspace, &skill_name)
                .and_then(|data| write_text(&output, &render_page(&data)));
            if let Err(error) = page {
                return Ok(fail(error));
            }
            println!("Wrote {}", output.display());
            if static_only {
                return Ok(0);
            }
            let listener = match TcpListener::bind(("127.0.0.1", port)) {
                Ok(listener) => listener,
                Err(error) => {
                    return Ok(fail(format!("cannot listen on 127.0.0.1:{port}: {error}")));
                }
            };
            let url = format!("http://127.0.0.1:{port}/");
            println!("Serving review at {url}");
            println!("Press Ctrl-C to stop.");
            if open {
                let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
            }
            serve(&listener, &output, &workspace.join("feedback.json"));
            Ok(0)
        }
        Command::CheckEvalSuite { eval_file, root } => {
            let root = root.unwrap_or_else(|| {
                eval_file
                    .parent()
                    .and_then(|parent| parent.parent())
                    .map(Into::into)
                    .unwrap_or_default()
            });
            let result = validate_suite(&root, &eval_file)?;
            let payload = json!({
                "ok": result.ok,
                "eval_count": result.eval_count,
                "failure_count": result.failure_count,
                "failures": result.failures,
            });
            println!("{}", dumps_pretty(&payload));
            Ok(u8::from(!result.ok))
        }
        Command::TrustScan {
            paths,
            changed,
            closure,
            json,
            no_fail,
        } => {
            let mut markers: Vec<Marker> = Vec::new();
            if !changed.is_empty() || !closure.is_empty() {
                markers.extend(scan_paths(&changed, "changed")?);
                markers.extend(scan_paths(&closure, "closure")?);
            }
            markers.extend(scan_paths(&paths, "scope")?);
            if json {
                let payload = json!({
                    "ok": markers.is_empty(),
                    "marker_count": markers.len(),
                    "markers": markers.iter().map(Marker::to_value).collect::<Vec<_>>(),
                });
                println!("{}", dumps_pretty(&sort_keys(payload)));
            } else {
                for marker in &markers {
                    println!(
                        "{}:{}:{}: {} {} [{}]: {}",
                        marker.file,
                        marker.line,
                        marker.column,
                        marker.scope,
                        marker.kind,
                        marker.scan,
                        marker.text
                    );
                }
                if markers.is_empty() {
                    println!("No trust markers found");
                }
            }
            Ok(u8::from(!markers.is_empty() && !no_fail))
        }
        Command::Planner { command } => match command {
            None => {
                skill_tools::planner_help::print_usage();
                Ok(0)
            }
            Some(command) => planner::run(command).map(|()| 0),
        },
        Command::RedQueen { command } => redqueen::run(command),
        Command::RustClean {
            root,
            age_days,
            dry_run,
            skip_protected_report,
            reaper,
        } => {
            if age_days < 1 {
                eprintln!("refusing age cutoffs below 1 day");
                return Ok(2);
            }
            rust_clean::run(&rust_clean::Options {
                root,
                age_days: u32::try_from(age_days).unwrap_or(u32::MAX),
                dry_run,
                skip_protected_report,
                reaper: reaper.unwrap_or_else(default_reaper),
            })
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("ERROR: {error}");
            ExitCode::from(1)
        }
    }
}
