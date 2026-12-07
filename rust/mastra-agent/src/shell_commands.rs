//! Port of `session/shell-commands.js`: heredoc-stripped command reading and the
//! `gh pr create` detector shared by tool observers.

use std::sync::LazyLock;

use regex::Regex;

use crate::js_text::{JS_WS_CLASS, js_trim};

static HEREDOC_START: LazyLock<Regex> = LazyLock::new(|| {
    // Alternation replaces the JS back-reference `\1`: a quoted delimiter must close with the same quote.
    compile(&format!(
        r#"<<-?[{ws}]*(?:'([A-Za-z_][A-Za-z0-9_]*)'|"([A-Za-z_][A-Za-z0-9_]*)"|([A-Za-z_][A-Za-z0-9_]*))"#,
        ws = JS_WS_CLASS
    ))
});

static GH_PR_CREATE: LazyLock<Regex> = LazyLock::new(|| {
    let ws = JS_WS_CLASS;
    compile(&format!(
        r"(?:^|\n|;|&&|\|\|)[{ws}]*gh[{ws}]+pr[{ws}]+create(?:[{ws}]|$)"
    ))
});

/// Compiles a constant pattern; every pattern in this module is covered by unit tests.
#[expect(
    clippy::expect_used,
    reason = "constant patterns, exercised by unit tests"
)]
fn compile(pattern: &str) -> Regex {
    Regex::new(pattern).expect("constant pattern compiles")
}

/// The command with heredoc bodies dropped, so prose inside a document never reads as a command.
pub fn executable_command(command: &str) -> String {
    let mut lines_out: Vec<&str> = Vec::new();
    let mut delimiter: Option<&str> = None;
    for line in command.split('\n') {
        if let Some(end) = delimiter {
            if js_trim(line) == end {
                delimiter = None;
            }
            continue;
        }
        lines_out.push(line);
        delimiter = HEREDOC_START.captures(line).and_then(|caps| {
            caps.get(1)
                .or_else(|| caps.get(2))
                .or_else(|| caps.get(3))
                .map(|m| m.as_str())
        });
    }
    lines_out.join("\n")
}

/// Whether the executable part of `command` runs `gh pr create`.
pub fn runs_pull_request_create(command: &str) -> bool {
    GH_PR_CREATE.is_match(&executable_command(command))
}
