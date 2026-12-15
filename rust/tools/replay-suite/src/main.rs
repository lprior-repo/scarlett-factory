use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use replay_suite::manifest::{ReplayKind, SuiteManifest};
use replay_suite::runner::{self, RunOptions};

fn print_usage() {
    eprintln!(
        "usage: replay-suite <list [--kind KIND] [--filter SUBSTR] | show <id> | validate | plan <id> [opts] | run <id> [opts]>"
    );
}

fn parse_run_options(args: &[String]) -> Result<RunOptions, String> {
    let mut opts = RunOptions::default();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--lab" => {
                i += 1;
                opts.lab_dir = Some(PathBuf::from(args.get(i).ok_or("--lab requires a path")?));
            }
            "--recorder" => {
                i += 1;
                opts.recorder_bin = Some(PathBuf::from(
                    args.get(i).ok_or("--recorder requires a path")?,
                ));
            }
            "--candidate" => {
                i += 1;
                opts.candidate_bin = Some(PathBuf::from(
                    args.get(i).ok_or("--candidate requires a path")?,
                ));
            }
            "--test-binary" => {
                i += 1;
                opts.test_binary = Some(PathBuf::from(
                    args.get(i).ok_or("--test-binary requires a path")?,
                ));
            }
            "--out" => {
                i += 1;
                opts.out_dir = Some(PathBuf::from(args.get(i).ok_or("--out requires a path")?));
            }
            "--parity-dir" => {
                i += 1;
                opts.parity_dir = Some(PathBuf::from(
                    args.get(i).ok_or("--parity-dir requires a path")?,
                ));
            }
            "--skip-guards" => {
                opts.skip_guards = true;
            }
            other => return Err(format!("unknown option '{other}'")),
        }
        i += 1;
    }
    Ok(opts)
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        return ExitCode::from(2);
    }

    let manifest = match SuiteManifest::load_default() {
        Ok(m) => m,
        Err(e) => {
            eprintln!("error loading manifest: {e}");
            return ExitCode::from(1);
        }
    };

    match args[0].as_str() {
        "validate" => match manifest.validate() {
            Ok(()) => {
                println!(
                    "OK: {} replay cases + {} fixture bundles ({} total retired scripts) validated",
                    manifest.retired_replay_scripts,
                    manifest.retired_fixture_scripts,
                    manifest.retired_total
                );
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("validation failed: {e}");
                ExitCode::from(1)
            }
        },
        "list" => {
            let mut kind_filter: Option<ReplayKind> = None;
            let mut substr: Option<String> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--kind" => {
                        i += 1;
                        let Some(k) = args.get(i) else {
                            eprintln!("--kind requires a value");
                            return ExitCode::from(2);
                        };
                        match ReplayKind::parse(k) {
                            Some(parsed) => kind_filter = Some(parsed),
                            None => {
                                eprintln!("unknown kind '{k}'");
                                return ExitCode::from(2);
                            }
                        }
                    }
                    "--filter" => {
                        i += 1;
                        let Some(s) = args.get(i) else {
                            eprintln!("--filter requires a value");
                            return ExitCode::from(2);
                        };
                        substr = Some(s.clone());
                    }
                    other => {
                        eprintln!("unknown list option '{other}'");
                        return ExitCode::from(2);
                    }
                }
                i += 1;
            }
            for case in &manifest.cases {
                if let Some(ref k) = kind_filter
                    && &case.kind != k
                {
                    continue;
                }
                if let Some(ref sub) = substr
                    && !case.id.contains(sub.as_str())
                {
                    continue;
                }
                println!("{}\t{}\t{}", case.id, case.kind, case.retired_script);
            }
            ExitCode::SUCCESS
        }
        "show" => {
            let Some(id) = args.get(1) else {
                print_usage();
                return ExitCode::from(2);
            };
            let Some(case) = manifest.find_case(id) else {
                eprintln!("unknown replay case '{id}'");
                return ExitCode::from(1);
            };
            println!("id: {}", case.id);
            println!("kind: {}", case.kind);
            println!("retired_script: {}", case.retired_script);
            println!("summary: {}", case.summary);
            println!("db: 127.0.0.1:{}/{}", case.pg_port, case.db_name);
            println!("ports: {:?}", case.ports);
            println!("profiles: {:?}", case.profiles);
            println!("input_files: {:?}", case.input_files);
            println!("sql_files: {:?}", case.sql_files);
            println!("fixture_bundles: {:?}", case.fixture_bundles);
            println!("inline_sql_file: {:?}", case.inline_sql_file);
            ExitCode::SUCCESS
        }
        "plan" => {
            let Some(id) = args.get(1) else {
                print_usage();
                return ExitCode::from(2);
            };
            let Some(case) = manifest.find_case(id) else {
                eprintln!("unknown replay case '{id}'");
                return ExitCode::from(1);
            };
            let opts = match parse_run_options(&args[2..]) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(2);
                }
            };
            match runner::build_execution_plan(&manifest, case, &opts) {
                Ok(plan) => {
                    println!("case: {} ({})", plan.case_id, plan.kind);
                    println!("guards: {:?}", plan.guards);
                    for (idx, cmd) in plan.commands.iter().enumerate() {
                        println!("step {}: {} {}", idx + 1, cmd.program, cmd.args.join(" "));
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("plan error: {e}");
                    ExitCode::from(1)
                }
            }
        }
        "run" => {
            let Some(id) = args.get(1) else {
                print_usage();
                return ExitCode::from(2);
            };
            let Some(case) = manifest.find_case(id) else {
                eprintln!("unknown replay case '{id}'");
                return ExitCode::from(1);
            };
            let opts = match parse_run_options(&args[2..]) {
                Ok(o) => o,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(2);
                }
            };
            match runner::execute_case(&manifest, case, &opts) {
                Ok(()) => {
                    println!("PASS: {}", case.id);
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("FAIL ({}): {e}", case.id);
                    ExitCode::from(1)
                }
            }
        }
        _ => {
            print_usage();
            ExitCode::from(2)
        }
    }
}
