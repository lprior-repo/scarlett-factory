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
    /// Validate portable skill folders.
    Validate {
        /// Path(s) to skill directories or SKILL.md files
        #[arg(required = true)]
        skill_paths: Vec<PathBuf>,
        /// Only print failures
        #[arg(long)]
        quiet: bool,
    },
    /// Package a validated portable skill folder as a .skill archive.
    Package {
        /// Path to a skill directory or SKILL.md
        skill_path: PathBuf,
        /// Directory for the generated .skill archive
        #[arg(short, long, default_value = "dist")]
        output_dir: PathBuf,
    },
    /// Run portable skill eval prompts through a configurable host command.
    RunEval {
        /// Path to the skill directory or SKILL.md
        skill_path: PathBuf,
        /// JSON file with evals or trigger queries
        #[arg(long, default_value = "evals/evals.json")]
        evals: PathBuf,
        /// Workspace root for generated artifacts
        #[arg(long)]
        workspace: Option<PathBuf>,
        #[arg(long, default_value_t = 1)]
        iteration: u32,
        /// Default configuration set to run
        #[arg(long, value_enum, default_value = "both")]
        mode: Mode,
        /// Custom configuration name; can be repeated and overrides --mode
        #[arg(long)]
        configuration: Vec<String>,
        /// Runs per eval/configuration
        #[arg(long, default_value_t = 1)]
        runs: u32,
        /// Host runner command template. Also read from SKILL_WRITER_RUNNER.
        #[arg(long)]
        command_template: Option<String>,
        /// Optional old/baseline skill path
        #[arg(long)]
        baseline_skill_path: Option<String>,
        /// Opaque model label passed to templates
        #[arg(long, default_value = "")]
        model: String,
        /// Command timeout in seconds
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        /// Regex whose presence in runner output means the skill triggered
        #[arg(long)]
        trigger_regex: Option<String>,
        /// Create artifact folders without invoking a host command
        #[arg(long)]
        manual: bool,
    },
    /// Aggregate grading artifacts into benchmark JSON and Markdown.
    AggregateBenchmark {
        /// Workspace containing grading.json artifacts
        workspace: PathBuf,
        /// Output benchmark.json path
        #[arg(long)]
        output_json: Option<PathBuf>,
        /// Output benchmark.md path
        #[arg(long)]
        output_md: Option<PathBuf>,
    },
    /// Generate a neutral HTML report for description optimization runs.
    GenerateReport {
        /// Description optimization JSON
        results_json: PathBuf,
        /// HTML output path
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Propose a better portable skill trigger description from eval evidence.
    ImproveDescription {
        /// Path to a skill directory or SKILL.md
        skill_path: PathBuf,
        /// JSON file with eval or trigger evidence
        #[arg(long)]
        results: Option<PathBuf>,
        /// Model command template. Also read from SKILL_WRITER_MODEL_CMD.
        #[arg(long)]
        command_template: Option<String>,
        /// Opaque model label passed to templates
        #[arg(long, default_value = "")]
        model: String,
        #[arg(long, default_value_t = 1024)]
        max_length: usize,
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        /// Optional JSON output path
        #[arg(long)]
        output: Option<PathBuf>,
    },
    /// Optimize a portable skill description against trigger evals.
    RunLoop {
        /// Path to skill directory or SKILL.md
        skill_path: PathBuf,
        /// Trigger eval JSON with queries/evals and should_trigger booleans
        evals: PathBuf,
        /// Workspace for optimizer artifacts
        #[arg(long)]
        workspace: Option<PathBuf>,
        #[arg(long, default_value_t = 3)]
        iterations: u32,
        #[arg(long, default_value_t = 0.7)]
        train_ratio: f64,
        /// Trigger runner command template. Also read from SKILL_WRITER_RUNNER.
        #[arg(long)]
        command_template: Option<String>,
        /// Description improver command template. Also read from SKILL_WRITER_MODEL_CMD.
        #[arg(long)]
        improver_command_template: Option<String>,
        /// Regex meaning the host selected the skill
        #[arg(long)]
        trigger_regex: Option<String>,
        #[arg(long, default_value = "")]
        model: String,
        #[arg(long, default_value_t = 600)]
        timeout: u64,
        #[arg(long, default_value_t = 1024)]
        max_length: usize,
        /// Write the best description back to SKILL.md
        #[arg(long)]
        apply: bool,
    },
    /// Generate a portable eval review page and optional feedback server.
    GenerateReview {
        /// Eval workspace containing transcript.md files
        workspace: PathBuf,
        /// Display name for the review page
        #[arg(long, default_value = "")]
        skill_name: String,
        /// Generated HTML path
        #[arg(long, default_value = "review.html")]
        output: PathBuf,
        /// Only write HTML; do not start a server
        #[arg(long = "static")]
        static_only: bool,
        #[arg(long, default_value_t = 8765)]
        port: u16,
        /// Open the local review page in a browser
        #[arg(long)]
        open: bool,
    },
    /// Validate verus-reviewer eval suite structure.
    CheckEvalSuite {
        /// Path to evals.json
        eval_file: PathBuf,
        /// Skill root containing eval fixture paths
        #[arg(long)]
        root: Option<PathBuf>,
    },
    /// Scan Rust/Verus files for trust markers.
    TrustScan {
        /// Files or directories to scan when scopes are not split.
        paths: Vec<PathBuf>,
        /// Changed proof-relevant files.
        #[arg(long, num_args = 1..)]
        changed: Vec<PathBuf>,
        /// Verifier trust-closure files or directories.
        #[arg(long, num_args = 1..)]
        closure: Vec<PathBuf>,
        /// Emit JSON instead of text.
        #[arg(long)]
        json: bool,
        /// Exit 0 even when markers are found.
        #[arg(long)]
        no_fail: bool,
    },
    /// Deterministic bead decomposition sessions (replaces planner.nu).
    Planner {
        #[command(subcommand)]
        command: Option<PlannerCommand>,
    },
    /// Deterministic Red Queen adversarial-QA state machine (replaces liza-advanced.nu).
    #[command(name = "redqueen")]
    RedQueen {
        #[command(subcommand)]
        command: RedQueenCommand,
    },
    /// Reap stale Cargo targets system-wide while protecting personal/model data.
    RustClean {
        /// Tree to scan (protected paths remain excluded)
        #[arg(long, default_value = "/")]
        root: PathBuf,
        #[arg(long, default_value_t = 1, allow_negative_numbers = true)]
        age_days: i64,
        #[arg(long)]
        dry_run: bool,
        /// Do not print the report-only Documents/Downloads inventory
        #[arg(long)]
        skip_protected_report: bool,
        #[arg(long)]
        reaper: Option<PathBuf>,
    },
}

/// Report an error the way the Python scripts did and return exit status 1.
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
