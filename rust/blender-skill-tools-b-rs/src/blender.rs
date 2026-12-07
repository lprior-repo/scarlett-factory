//! Runs a typed Blender program headless and returns its JSON result.
//!
//! The program is rendered from [`crate::py::Block`] at runtime into a temporary file that is
//! removed after the run. Its final output is one `@@JSON@@{...}` line; failures inside the
//! program are reported as `{"ok": false, "error": ...}` and surface here as `Err`.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::helpers;
use crate::py::{self, Block, Expr, Stmt, call, name, pos, s};

const MARK: &str = "@@JSON@@";

/// Locates the Blender executable: `BLENDER_EXE`, then `blender` on `PATH`.
pub fn find_blender() -> Result<PathBuf> {
    if let Some(exe) = env::var_os("BLENDER_EXE") {
        return Ok(PathBuf::from(exe));
    }
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .map(|dir| dir.join("blender"))
        .find(|candidate| candidate.is_file())
        .ok_or_else(|| anyhow!("blender not found: set BLENDER_EXE or put blender on PATH"))
}

/// Wraps `body` in the standard harness: helper prelude, then the body inside a `try` whose
/// handler emits `{"ok": False, "error": ...}` and exits 1. `body` must end by calling `_emit`.
pub fn harness(body: Block) -> Block {
    wrap(body, true)
}

/// Source for a live session (blender-mcp or the UI): the same program as [`harness`] without
/// `sys.exit`, so a failed call reports through `_emit` and leaves Blender running.
pub fn live_source(body: Block) -> String {
    py::render(&wrap(body, false))
}

fn wrap(body: Block, exit_on_error: bool) -> Block {
    let mut program = Block::new();
    program.import("json");
    program.import("sys");
    program.import("bpy");
    program.comment("Generated at runtime by blender-tools-b; not a stored source file.");
    program.0.extend(helpers::prelude().0);
    let mut handler = Block::new();
    handler.expr(call(
        "_emit",
        vec![pos(py::dict(vec![
            (s("ok"), py::boolean(false)),
            (
                s("error"),
                call("type", vec![pos(name("_exc"))])
                    .attr("__name__")
                    .add(s(": "))
                    .add(call("str", vec![pos(name("_exc"))])),
            ),
        ]))],
    ));
    if exit_on_error {
        handler.push(Stmt::Expr(call("sys.exit", vec![pos(Expr::Int(1))])));
    }
    program.push(Stmt::Try(body, "_exc".to_owned(), handler));
    program
}

/// Renders and runs `program`, optionally on a `.blend` file. Returns the parsed result object.
pub fn execute(program: Block, blend: Option<&Path>) -> Result<Value> {
    let exe = find_blender()?;
    let source = py::render(&harness(program));
    let script = temp_script_path();
    fs::write(&script, source).with_context(|| format!("writing {}", script.display()))?;

    let mut cmd = Command::new(&exe);
    cmd.arg("-b");
    if let Some(blend) = blend {
        cmd.arg(blend);
    }
    cmd.arg("--python-exit-code")
        .arg("1")
        .arg("-P")
        .arg(&script)
        .arg("--");
    let output = cmd
        .output()
        .with_context(|| format!("launching {}", exe.display()));
    let _ = fs::remove_file(&script);
    let output = output?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    match stdout.lines().rev().find_map(|l| l.strip_prefix(MARK)) {
        Some(json) => {
            let value: Value = serde_json::from_str(json).context("parsing Blender JSON result")?;
            if value.get("ok") == Some(&Value::Bool(false)) {
                let err = value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error");
                bail!("{err}");
            }
            Ok(value)
        }
        None => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let lines: Vec<&str> = stderr.lines().collect();
            let tail = &lines[lines.len().saturating_sub(15)..];
            bail!(
                "blender produced no result (exit {:?})\n{}",
                output.status.code(),
                tail.join("\n")
            )
        }
    }
}

fn temp_script_path() -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    env::temp_dir().join(format!("blender-tools-b-{}-{nanos}.py", std::process::id()))
}

/// Builds `_emit(<dict literal>)`, the final statement of a program body.
pub fn emit_result(fields: Vec<(&str, Expr)>) -> Stmt {
    let items = fields.into_iter().map(|(k, v)| (s(k), v)).collect();
    Stmt::Expr(call("_emit", vec![pos(py::dict(items))]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn harness_wraps_body_and_emits_error_dict_inline() {
        let mut body = Block::new();
        body.expr(call("print", vec![pos(s("hi"))]));
        let rendered = py::render(&harness(body));
        assert!(rendered.contains("try:\n    print('hi')\nexcept Exception as _exc:"));
        assert!(rendered.contains("'ok': False"));
        assert!(rendered.contains("sys.exit(1)"));
        assert!(rendered.contains("def _emit("));
        assert!(!rendered.contains("_error_result"));
    }
}
