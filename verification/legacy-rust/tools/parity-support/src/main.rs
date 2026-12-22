use std::env;
use std::path::{Path, PathBuf};
use std::process;

use parity_support::fake_provider::build_fake_provider;
use parity_support::git_remote_lab::{lab_path_or_cwd, serve_stdio, verify_publish};
use parity_support::hold_run::{hold_release, hold_script, hold_send, hold_wait_arrived};
use parity_support::native_release::launch_native_release;
use parity_support::original_home::{
    copy_factory_index, original_home, record_original_http, start_replay_server,
};
use parity_support::original_lab::{OriginalLabConfig, run_original_lab};
use parity_support::run_worker::run_worker;
use parity_support::run_worker_service::run_worker_service;
use parity_support::util::{Result, SupportError, default_repo_root};
use parity_support::wait_ready::{mono_cs, wait_ready};
use parity_support::worker_source::stage_worker_source;

fn usage_text() -> &'static str {
    "usage: parity-support <subcommand> [args...]\n\
subcommands:\n\
  hold-script <out> <release> <arrived> [text]\n\
  hold-wait-arrived <arrived>\n\
  hold-send <port> <session> <message> <out-prefix>\n\
  hold-release <path>\n\
  mono-cs\n\
  wait-ready <url> <pid> [extra-http-args...]\n\
  original-home\n\
  copy-factory-index <root> <dest>\n\
  record-original-http <recorder> <lab> <recording> <name> <inputs> [env...]\n\
  start-replay-server <log> <base-url> [--lab <dir>] [-- <cmd...>]\n\
  original-lab [--repo-root <dir>] <scratch-dir> <rust-anything-bin> [app-args...]\n\
  launch-native-release [--repo-root <dir>] [--build-only] [args...]\n\
  build-fake-provider [--parity-root <dir>]\n\
  git-remote-serve [--lab <dir>]\n\
  git-remote-verify <lab> <mirror-revision> <branch> <tree> [mode]\n\
  stage-worker-source [--repo-root <dir>] [--optional] [--rev <rev>] <lab> <file>\n\
  run-worker [--repo-root <dir>] <merge|feeder> <node-bin> <recorder-bin> <driver-bin> [candidate-bin]\n\
  run-worker-service [--repo-root <dir>] <node-bin> <merge-bin> <feeder-bin> <harness-bin>"
}

fn take_flag_value(args: &[String], flag: &str) -> (Option<String>, Vec<String>) {
    let mut found = None;
    let mut rest = Vec::with_capacity(args.len());
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag && i + 1 < args.len() && found.is_none() {
            found = Some(args[i + 1].clone());
            i += 2;
        } else {
            rest.push(args[i].clone());
            i += 1;
        }
    }
    (found, rest)
}

fn dispatch(args: &[String]) -> Result<()> {
    let Some((subcmd, rest)) = args.split_first() else {
        return Err(SupportError::new(2, usage_text()));
    };
    match subcmd.as_str() {
        "-h" | "--help" | "help" => {
            println!("{}", usage_text());
            Ok(())
        }
        "hold-script" => {
            if rest.len() < 3 || rest.len() > 4 {
                return Err(SupportError::new(
                    2,
                    "usage: parity-support hold-script <out> <release> <arrived> [text]",
                ));
            }
            hold_script(
                Path::new(&rest[0]),
                Path::new(&rest[1]),
                Path::new(&rest[2]),
                rest.get(3).map(String::as_str),
            )
        }
        "hold-wait-arrived" => {
            if rest.len() != 1 {
                return Err(SupportError::new(
                    2,
                    "usage: parity-support hold-wait-arrived <arrived>",
                ));
            }
            hold_wait_arrived(Path::new(&rest[0]))
        }
        "hold-send" => {
            if rest.len() != 4 {
                return Err(SupportError::new(
                    2,
                    "usage: parity-support hold-send <port> <session> <message> <out-prefix>",
                ));
            }
            let port: u16 = rest[0]
                .parse()
                .map_err(|_| SupportError::new(2, "invalid port"))?;
            let _ = hold_send(port, &rest[1], &rest[2], Path::new(&rest[3]))?;
            Ok(())
        }
        "hold-release" => {
            if rest.len() != 1 {
                return Err(SupportError::new(
                    2,
                    "usage: parity-support hold-release <path>",
                ));
            }
            hold_release(Path::new(&rest[0]))
        }
        "mono-cs" => {
            println!("{}", mono_cs());
            Ok(())
        }
        "wait-ready" => {
            if rest.len() < 2 {
                return Err(SupportError::new(
                    2,
                    "usage: parity-support wait-ready <url> <pid> [extra-http-args...]",
                ));
            }
            wait_ready(&rest[0], &rest[1], None, &rest[2..])
        }
        "original-home" => {
            let dir = original_home()?;
            print!("{}", dir.display());
            Ok(())
        }
        "copy-factory-index" => {
            if rest.len() != 2 {
                return Err(SupportError::new(
                    2,
                    "usage: parity-support copy-factory-index <root> <dest>",
                ));
            }
            copy_factory_index(Path::new(&rest[0]), Path::new(&rest[1]))
        }
        "record-original-http" => {
            if rest.len() < 5 {
                return Err(SupportError::new(
                    2,
                    "usage: parity-support record-original-http <recorder> <lab> <recording> <name> <inputs> [env...]",
                ));
            }
            record_original_http(
                Path::new(&rest[0]),
                Path::new(&rest[1]),
                Path::new(&rest[2]),
                &rest[3],
                Path::new(&rest[4]),
                &rest[5..],
            )
        }
        "start-replay-server" => {
            if rest.len() < 2 {
                return Err(SupportError::new(
                    2,
                    "usage: parity-support start-replay-server <log> <base-url> [--lab <dir>] [-- <cmd...>]",
                ));
            }
            let log = Path::new(&rest[0]);
            let base = &rest[1];
            let tail = &rest[2..];
            let (before_dd, cmd_args) = match tail.iter().position(|a| a == "--") {
                Some(idx) => (&tail[..idx], &tail[idx + 1..]),
                None => (tail, &[][..]),
            };
            let (lab_opt, _) = take_flag_value(before_dd, "--lab");
            let lab_pb = lab_opt.map(PathBuf::from);
            let pid = start_replay_server(log, base, lab_pb.as_deref(), cmd_args)?;
            println!("{pid}");
            Ok(())
        }
        "original-lab" => {
            let (repo_opt, pos) = take_flag_value(rest, "--repo-root");
            if pos.len() < 2 {
                return Err(SupportError::new(
                    2,
                    "usage: parity-support original-lab [--repo-root <dir>] SCRATCH_DIR RUST_ANYTHING_BIN [rust-anything app args...]",
                ));
            }
            let repo_root = repo_opt
                .map(PathBuf::from)
                .unwrap_or_else(default_repo_root);
            let cfg = OriginalLabConfig::from_env(repo_root)?;
            run_original_lab(Path::new(&pos[0]), Path::new(&pos[1]), &pos[2..], &cfg)
        }
        "launch-native-release" => {
            let (repo_opt, pos) = take_flag_value(rest, "--repo-root");
            let repo_root = repo_opt
                .map(PathBuf::from)
                .unwrap_or_else(default_repo_root);
            let (build_only, run_args) = if pos.first().map(String::as_str) == Some("--build-only")
            {
                (true, &pos[1..])
            } else {
                (false, &pos[..])
            };
            if let Some(binary) = launch_native_release(&repo_root, build_only, run_args)? {
                println!("{}", binary.display());
            }
            Ok(())
        }
        "build-fake-provider" => {
            let (parity_opt, _) = take_flag_value(rest, "--parity-root");
            let parity_root = parity_opt
                .map(PathBuf::from)
                .unwrap_or_else(|| default_repo_root().join("rust/parity"));
            let binary = build_fake_provider(&parity_root)?;
            println!("{}", binary.display());
            Ok(())
        }
        "git-remote-serve" => {
            let (lab_opt, _) = take_flag_value(rest, "--lab");
            let lab_dir = lab_path_or_cwd(lab_opt.as_deref().map(Path::new))?;
            serve_stdio(&lab_dir)
        }
        "git-remote-verify" => {
            if rest.len() < 4 || rest.len() > 5 {
                return Err(SupportError::new(
                    2,
                    "usage: parity-support git-remote-verify <lab> <mirror-revision> <branch> <tree> [mode]",
                ));
            }
            let mode = rest.get(4).map(String::as_str).unwrap_or("");
            verify_publish(Path::new(&rest[0]), &rest[1], &rest[2], &rest[3], mode)
        }
        "stage-worker-source" => {
            let (repo_opt, rem1) = take_flag_value(rest, "--repo-root");
            let (rev_opt, rem2) = take_flag_value(&rem1, "--rev");
            let mut optional = false;
            let mut pos = Vec::new();
            for item in rem2 {
                if item == "--optional" {
                    optional = true;
                } else {
                    pos.push(item);
                }
            }
            if pos.len() != 2 {
                return Err(SupportError::new(
                    2,
                    "usage: parity-support stage-worker-source [--repo-root <dir>] [--optional] [--rev <rev>] <lab> <file>",
                ));
            }
            let repo_root = repo_opt
                .map(PathBuf::from)
                .unwrap_or_else(default_repo_root);
            stage_worker_source(
                &repo_root,
                Path::new(&pos[0]),
                &pos[1],
                optional,
                rev_opt.as_deref(),
            )
        }
        "run-worker" => {
            let (repo_opt, pos) = take_flag_value(rest, "--repo-root");
            if pos.len() != 4 && pos.len() != 5 {
                return Err(SupportError::new(
                    2,
                    "usage: parity-support run-worker [--repo-root <dir>] <merge|feeder> <node-bin> <recorder-bin> <driver-bin> [candidate-bin]",
                ));
            }
            let repo_root = repo_opt
                .map(PathBuf::from)
                .unwrap_or_else(default_repo_root);
            let evidence = run_worker(
                &repo_root,
                &pos[0],
                Path::new(&pos[1]),
                Path::new(&pos[2]),
                Path::new(&pos[3]),
                pos.get(4).map(Path::new),
            )?;
            println!("{} recordings: {}/app-cases", pos[0], evidence.display());
            Ok(())
        }
        "run-worker-service" => {
            let (repo_opt, pos) = take_flag_value(rest, "--repo-root");
            if pos.len() != 4 {
                return Err(SupportError::new(
                    2,
                    "usage: parity-support run-worker-service [--repo-root <dir>] <node-bin> <merge-bin> <feeder-bin> <harness-bin>",
                ));
            }
            let repo_root = repo_opt
                .map(PathBuf::from)
                .unwrap_or_else(default_repo_root);
            run_worker_service(
                &repo_root,
                Path::new(&pos[0]),
                Path::new(&pos[1]),
                Path::new(&pos[2]),
                Path::new(&pos[3]),
            )
        }
        other => Err(SupportError::new(
            2,
            format!("unknown subcommand: {other}\n{}", usage_text()),
        )),
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if let Err(err) = dispatch(&args) {
        eprintln!("{}", err.message);
        process::exit(err.code);
    }
}
