//! Neutral HTML report for description optimization runs (port of `generate_report.py`).

use std::path::{Path, PathBuf};

use anyhow::Result;
use serde_json::Value;

use crate::pyval::{py_str, to_float};
use crate::util::{get, write_text};

/// `html.escape(str(value))`.
fn esc(value: &Value) -> String {
    let text = if value.is_null() {
        String::new()
    } else {
        py_str(value)
    };
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#x27;")
}

fn pct(value: &Value) -> String {
    match to_float(value) {
        Some(number) => format!("{:.1}%", number * 100.0),
        None => "n/a".to_string(),
    }
}

pub fn render_report(data: &Value) -> String {
    let empty = Value::Null;
    let heldout = data.get("heldout").unwrap_or(&empty);
    let heldout_summary = get(heldout, "summary");
    let rows: String = get(data, "iterations")
        .as_array()
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    let summary = get(item, "summary");
                    format!(
                        "<tr><td>{}</td><td>{}</td><td><pre>{}</pre></td><td>{}</td><td>{}</td></tr>",
                        esc(get(item, "iteration")),
                        pct(get(summary, "accuracy")),
                        esc(get(item, "description")),
                        esc(get(summary, "total")),
                        esc(get(summary, "failed")),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <title>Skill Description Optimization</title>
  <style>
    body {{ font-family: system-ui, sans-serif; margin: 2rem; color: #17202a; background: #f8fafc; }}
    h1, h2 {{ margin-bottom: 0.4rem; }}
    .card {{ background: white; border: 1px solid #d9e2ec; border-radius: 8px; padding: 1rem; margin: 1rem 0; }}
    table {{ width: 100%; border-collapse: collapse; background: white; }}
    th, td {{ border: 1px solid #d9e2ec; padding: 0.65rem; vertical-align: top; }}
    th {{ background: #102a43; color: white; text-align: left; }}
    pre {{ white-space: pre-wrap; margin: 0; font-family: ui-monospace, SFMono-Regular, Menlo, monospace; }}
    .muted {{ color: #627d98; }}
  </style>
</head>
<body>
  <h1>Skill Description Optimization</h1>
  <p class="muted">Skill: {skill}</p>
  <div class="card">
    <h2>Final Description</h2>
    <pre>{final_description}</pre>
  </div>
  <div class="card">
    <h2>Held-out Score</h2>
    <p>{accuracy} over {total} cases</p>
  </div>
  <h2>Iterations</h2>
  <table>
    <thead><tr><th>Iteration</th><th>Accuracy</th><th>Description</th><th>Total</th><th>Failed</th></tr></thead>
    <tbody>{rows}</tbody>
  </table>
</body>
</html>
"#,
        skill = esc(get(data, "skill_name")),
        final_description = esc(get(data, "final_description")),
        accuracy = pct(get(heldout_summary, "accuracy")),
        total = esc(get(heldout_summary, "total")),
    )
}

pub fn write_report(data: &Value, output_path: &Path) -> Result<PathBuf> {
    write_text(output_path, &render_report(data))?;
    Ok(output_path.to_path_buf())
}
