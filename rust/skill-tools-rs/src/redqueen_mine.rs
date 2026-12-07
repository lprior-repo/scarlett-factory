//! Spec mining: turn a project's own promises (README commands, `--help`, doc tests, debt markers)
//! into permanent `done_when` checks.

use std::path::Path;

use anyhow::Result;
use regex::Regex;
use serde_json::json;

use crate::planner::now_timestamp;
use crate::redqueen::RULE;
use crate::redqueen_board::{append_done_when, read_task, update_task};
use crate::redqueen_logic::{expand_dir, int_of, sh_quote, shell, str_of};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lang {
    Rust,
    Gleam,
    Python,
    Node,
    Unknown,
}

impl Lang {
    pub fn name(self) -> &'static str {
        match self {
            Lang::Rust => "rust",
            Lang::Gleam => "gleam",
            Lang::Python => "python",
            Lang::Node => "node",
            Lang::Unknown => "unknown",
        }
    }
}

/// Project language from its manifest files.
pub fn detect_lang(dir: &str) -> Lang {
    let has = |name: &str| Path::new(dir).join(name).exists();
    if has("Cargo.toml") {
        Lang::Rust
    } else if has("gleam.toml") {
        Lang::Gleam
    } else if has("pyproject.toml") || has("setup.py") {
        Lang::Python
    } else if has("package.json") {
        Lang::Node
    } else {
        Lang::Unknown
    }
}

/// Runnable commands from fenced shell blocks: one command per non-comment line, `$ `/`> ` prompts stripped.
pub fn readme_commands(content: &str) -> Vec<String> {
    let mut commands = Vec::new();
    let mut in_block = false;
    let mut current = String::new();
    let flush = |commands: &mut Vec<String>, current: &str| {
        if !current.trim().is_empty() {
            commands.push(current.trim().to_owned());
        }
    };
    for line in content.lines() {
        let opens_shell = ["```bash", "```shell", "```sh", "```console"]
            .iter()
            .any(|fence| line.starts_with(fence));
        if opens_shell {
            in_block = true;
            current.clear();
        } else if line.starts_with("```") && in_block {
            flush(&mut commands, &current);
            in_block = false;
            current.clear();
        } else if in_block {
            let trimmed = line.trim();
            if !trimmed.is_empty() && !trimmed.starts_with('#') {
                let cleaned = trimmed
                    .strip_prefix("$ ")
                    .or_else(|| trimmed.strip_prefix("> "))
                    .unwrap_or(trimmed);
                flush(&mut commands, &current);
                current = cleaned.to_owned();
            }
        }
    }
    commands
}

/// Subcommand names listed under a `Commands:` style heading of `--help` output.
pub fn help_subcommands(help: &str) -> Vec<String> {
    let heading = Regex::new(r"^(commands|subcommands|available commands)").ok();
    let mut found = Vec::new();
    let mut in_commands = false;
    for line in help.lines() {
        let trimmed = line.trim();
        let is_heading = heading
            .as_ref()
            .is_some_and(|re| re.is_match(&trimmed.to_lowercase()));
        if is_heading {
            in_commands = true;
        } else if in_commands {
            if trimmed.is_empty() {
                in_commands = false;
            } else if let Some(first) = trimmed.split_whitespace().next()
                && first != "help"
                && !first.starts_with('-')
                && !first.starts_with('─')
            {
                found.push(first.to_owned());
            }
        }
    }
    found
}

struct Miner<'a> {
    task_id: &'a str,
    severity: &'a str,
    added: u32,
}

impl Miner<'_> {
    /// Lock one check at the task's current generation.
    fn lock(&mut self, cmd: &str, dimension: &str, severity: &str) -> Result<()> {
        update_task(self.task_id, |task| {
            let generation = int_of(task, "generation");
            append_done_when(
                task,
                json!({
                    "cmd": cmd,
                    "expect_exit": 0,
                    "dimension": dimension,
                    "generation": generation,
                    "severity": severity,
                    "added_at": now_timestamp(),
                }),
            )
        })?;
        self.added += 1;
        Ok(())
    }

    fn lock_default(&mut self, cmd: &str, dimension: &str) -> Result<()> {
        let severity = self.severity;
        self.lock(cmd, dimension, severity)
    }
}

pub fn spec_mine(
    task_id: &str,
    project_dir: &str,
    bin: &str,
    readme: &str,
    severity: &str,
) -> Result<()> {
    let dir = expand_dir(project_dir);
    let quoted = sh_quote(&dir);
    let lang = detect_lang(&dir);
    let mut miner = Miner {
        task_id,
        severity,
        added: 0,
    };
    println!("SPEC MINING");
    println!("{RULE}");
    println!("  Project: {dir}");
    println!("  Language: {}", lang.name());
    println!();

    mine_readme(&mut miner, &dir, &quoted, readme)?;
    mine_help(&mut miner, bin)?;
    mine_doctests(&mut miner, &quoted, lang)?;
    mine_debt(&mut miner, &quoted)?;
    if lang == Lang::Rust {
        println!();
        println!("Mining type safety (Rust)...");
        let cmd = format!("cd {quoted} && cargo clippy -- -D clippy::unwrap_used");
        miner.lock(&cmd, "spec-type-safety", "MAJOR")?;
        println!("  CHECK LOCKED [spec-type-safety]: cargo clippy -- -D clippy::unwrap_used");
    }
    println!();
    println!(
        "SPEC MINING COMPLETE: {} checks added to done_when ratchet",
        miner.added
    );
    Ok(())
}

fn mine_readme(miner: &mut Miner<'_>, dir: &str, quoted: &str, readme: &str) -> Result<()> {
    let path = if readme.is_empty() {
        format!("{dir}/README.md")
    } else {
        readme.to_owned()
    };
    let Ok(content) = std::fs::read_to_string(&path) else {
        println!("  No README.md found — skipping");
        return Ok(());
    };
    println!("Mining README...");
    for cmd in readme_commands(&content) {
        let task = read_task(miner.task_id)?;
        let status = str_of(&task, "status");
        if status == "MERGED" || status == "APPROVED" {
            println!("  SKIP: task is {status}");
            continue;
        }
        miner.lock_default(&format!("cd {quoted} && {cmd}"), "spec-readme")?;
        println!("  CHECK LOCKED [spec-readme]: cd {quoted} && {cmd}");
    }
    Ok(())
}

fn mine_help(miner: &mut Miner<'_>, bin: &str) -> Result<()> {
    if bin.is_empty() {
        return Ok(());
    }
    println!();
    println!("Mining CLI --help...");
    let help = shell(&format!("{bin} --help"));
    if help.exit != 0 {
        println!("  {bin} --help failed — skipping CLI mining");
        return Ok(());
    }
    for subcommand in help_subcommands(&help.stdout) {
        miner.lock_default(&format!("{bin} {subcommand} --help"), "spec-help")?;
        println!("  CHECK LOCKED [spec-help]: {bin} {subcommand} --help");
    }
    miner.lock_default(&format!("{bin} --version"), "spec-help")?;
    println!("  CHECK LOCKED [spec-help]: {bin} --version");
    Ok(())
}

fn mine_doctests(miner: &mut Miner<'_>, quoted: &str, lang: Lang) -> Result<()> {
    println!();
    println!("Mining doc comments...");
    match lang {
        Lang::Rust => {
            let found = shell(&format!(
                "cd {quoted} && grep -rl '/// # Examples' src/ 2>/dev/null"
            ));
            if found.exit == 0 && !found.stdout.trim().is_empty() {
                miner.lock_default(&format!("cd {quoted} && cargo test --doc"), "spec-doctest")?;
                println!("  CHECK LOCKED [spec-doctest]: cargo test --doc");
            }
        }
        Lang::Python => {
            let found = shell(&format!(
                "cd {quoted} && grep -rl '>>>' --include='*.py' . 2>/dev/null"
            ));
            if found.exit == 0 {
                for file in found.stdout.lines().filter(|line| !line.is_empty()) {
                    let cmd = format!("cd {quoted} && python -m doctest {}", sh_quote(file));
                    miner.lock_default(&cmd, "spec-doctest")?;
                    println!("  CHECK LOCKED [spec-doctest]: python -m doctest {file}");
                }
            }
        }
        Lang::Gleam | Lang::Node | Lang::Unknown => {}
    }
    Ok(())
}

/// TODO/FIXME/HACK/XXX markers in any language become one OBSERVATION-level check.
fn mine_debt(miner: &mut Miner<'_>, quoted: &str) -> Result<()> {
    let found = shell(&format!(
        "cd {quoted} && grep -rn 'TODO\\|FIXME\\|HACK\\|XXX' --include='*.rs' --include='*.py' --include='*.gleam' --include='*.ts' --include='*.js' src/ lib/ . 2>/dev/null | head -50"
    ));
    let markers = found.stdout.lines().filter(|line| !line.is_empty()).count();
    if found.exit == 0 && markers > 0 {
        let cmd = format!(
            "cd {quoted} && ! grep -rn 'TODO\\|FIXME\\|HACK\\|XXX' --include='*.rs' --include='*.py' --include='*.gleam' src/ lib/ 2>/dev/null | head -1"
        );
        miner.lock(&cmd, "spec-debt", "OBSERVATION")?;
        println!("  CHECK LOCKED [spec-debt]: {markers} TODO/FIXME/HACK/XXX markers found");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readme_commands_come_from_shell_fences_only() {
        let readme = "intro\n```bash\n# comment\n$ cargo build\n> cargo test\nls -la\n```\n```json\n{\"a\": 1}\n```\n```sh\nmake\n```\n";
        assert_eq!(
            readme_commands(readme),
            vec!["cargo build", "cargo test", "ls -la", "make"]
        );
    }

    #[test]
    fn help_subcommands_skip_help_and_flags() {
        let help = "Usage: x\n\nCommands:\n  build   Build it\n  help    Print help\n  -h      flag\n  test    Test it\n\nOptions:\n  --v\n";
        assert_eq!(help_subcommands(help), vec!["build", "test"]);
    }
}
