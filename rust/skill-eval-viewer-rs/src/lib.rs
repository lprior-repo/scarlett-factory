//! Static eval review page rendered from collected run data, plus the form
//! decoder for its feedback submission. The page contains no scripts and no
//! inline event handlers: navigation is anchor links and feedback is a plain
//! HTML form POST.

use std::fmt::Write as _;

use serde_json::{Value, json};

const STYLE: &str = "\
:root { --bg: #f7f2e8; --panel: #fffaf0; --ink: #1e1a16; --muted: #756b5f; --line: #ded0bd; --accent: #a44f2a; --good: #2f7d46; --bad: #a33b34; }\
* { box-sizing: border-box; }\
body { margin: 0; font-family: ui-serif, Georgia, serif; color: var(--ink); background: var(--bg); }\
header { padding: 1rem 1.5rem; background: #201914; color: white; }\
header h1 { margin: 0; font: 700 1.1rem system-ui, sans-serif; }\
header p { margin: 0.25rem 0 0; color: #dbcdbd; font-size: 0.85rem; }\
nav { padding: 0.75rem 1.5rem; background: var(--panel); border-bottom: 1px solid var(--line); display: flex; flex-wrap: wrap; gap: 0.5rem; }\
nav a { color: var(--accent); font-weight: 700; text-decoration: none; border: 1px solid var(--line); border-radius: 999px; padding: 0.3rem 0.7rem; background: white; }\
main { padding: 1rem; }\
section.run { background: var(--panel); border: 1px solid var(--line); border-radius: 10px; margin-bottom: 1.5rem; overflow: hidden; }\
section.run > h2 { margin: 0; padding: 0.75rem 1rem; font: 700 0.78rem system-ui, sans-serif; text-transform: uppercase; letter-spacing: 0.06em; color: var(--muted); border-bottom: 1px solid var(--line); background: rgba(255,255,255,0.45); }\
.block { padding: 1rem; border-bottom: 1px solid var(--line); }\
.block:last-child { border-bottom: 0; }\
.block h3 { margin: 0 0 0.5rem; font: 700 0.78rem system-ui, sans-serif; text-transform: uppercase; color: var(--muted); }\
pre { white-space: pre-wrap; word-break: break-word; margin: 0; font: 0.86rem ui-monospace, SFMono-Regular, Menlo, monospace; }\
.file { border: 1px solid var(--line); border-radius: 8px; margin-bottom: 0.75rem; background: white; overflow: hidden; }\
.file-head { padding: 0.55rem 0.75rem; background: #f2e7d8; font: 700 0.78rem ui-monospace, SFMono-Regular, Menlo, monospace; display: flex; justify-content: space-between; gap: 1rem; }\
.file-body { padding: 0.75rem; overflow: auto; }\
.file img, .file iframe { max-width: 100%; border: 0; }\
.file iframe { height: 70vh; width: 100%; }\
textarea { width: 100%; min-height: 120px; resize: vertical; border: 1px solid var(--line); border-radius: 8px; padding: 0.8rem; font: 1rem ui-serif, Georgia, serif; background: white; color: var(--ink); }\
button { border: 1px solid var(--accent); background: var(--accent); color: white; border-radius: 999px; padding: 0.55rem 1rem; cursor: pointer; font-weight: 700; }\
.grade-pass { color: var(--good); font-weight: 700; }\
.grade-fail { color: var(--bad); font-weight: 700; }\
.muted { color: var(--muted); }";

/// Escape text for HTML element content and double-quoted attributes.
pub fn escape_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn render_file(out: &mut String, file: &Value) {
    let name = escape_html(str_field(file, "name"));
    let kind = str_field(file, "type");
    let data_uri = str_field(file, "data_uri");
    let download = if data_uri.is_empty() {
        let mime = match str_field(file, "mime") {
            "" => "application/octet-stream",
            mime => mime,
        };
        format!(
            "data:{};base64,{}",
            escape_html(mime),
            escape_html(str_field(file, "data_b64"))
        )
    } else {
        escape_html(data_uri)
    };
    let _ = write!(
        out,
        "<div class=\"file\"><div class=\"file-head\"><span>{name}</span><a download=\"{name}\" href=\"{download}\">Download</a></div><div class=\"file-body\">"
    );
    match kind {
        "text" => {
            let _ = write!(
                out,
                "<pre>{}</pre>",
                escape_html(str_field(file, "content"))
            );
        }
        "image" => {
            let _ = write!(
                out,
                "<img src=\"{}\" alt=\"{name}\">",
                escape_html(data_uri)
            );
        }
        "pdf" => {
            let _ = write!(out, "<iframe src=\"{}\"></iframe>", escape_html(data_uri));
        }
        _ => {
            let _ = write!(
                out,
                "<a download=\"{name}\" href=\"{download}\">Download file</a>"
            );
        }
    }
    out.push_str("</div></div>");
}

fn render_grades(out: &mut String, grading: &Value) {
    let expectations = grading
        .get("expectations")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    out.push_str("<div class=\"block\"><h3>Grades</h3>");
    if expectations.is_empty() {
        out.push_str("<p class=\"muted\">No grade details.</p>");
    }
    for expectation in expectations {
        let passed = expectation
            .get("passed")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let (class, label) = if passed {
            ("grade-pass", "PASS")
        } else {
            ("grade-fail", "FAIL")
        };
        let _ = write!(
            out,
            "<p><span class=\"{class}\">{label}</span> {}<br><span class=\"muted\">{}</span></p>",
            escape_html(str_field(expectation, "text")),
            escape_html(str_field(expectation, "evidence")),
        );
    }
    out.push_str("</div>");
}

/// Render the full review page: one section per run with its prompt, outputs,
/// grades and a feedback box, all inside one form that posts to `/api/feedback`.
pub fn render_page(data: &Value) -> String {
    let skill = match str_field(data, "skill_name") {
        "" => "skill",
        name => name,
    };
    let runs = data
        .get("runs")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let mut out = String::new();
    let _ = write!(
        out,
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width, initial-scale=1\"><title>Eval Review: {}</title><style>{STYLE}</style></head><body>",
        escape_html(skill)
    );
    let _ = write!(
        out,
        "<header><h1>Eval Review: {}</h1><p>Review real outputs, leave feedback, and submit when finished. {} run(s).</p></header>",
        escape_html(skill),
        runs.len()
    );
    if runs.is_empty() {
        out.push_str("<main><p class=\"muted\">No runs found.</p></main></body></html>");
        return out;
    }
    out.push_str("<nav>");
    for index in 0..runs.len() {
        let _ = write!(out, "<a href=\"#run-{index}\">Run {}</a>", index + 1);
    }
    out.push_str("</nav><form method=\"post\" action=\"/api/feedback\"><main>");
    for (index, run) in runs.iter().enumerate() {
        let id = str_field(run, "id");
        let prompt = match str_field(run, "prompt") {
            "" => id,
            prompt => prompt,
        };
        let _ = write!(
            out,
            "<section class=\"run\" id=\"run-{index}\"><h2>Run {} of {}: {}</h2>",
            index + 1,
            runs.len(),
            escape_html(id)
        );
        let _ = write!(
            out,
            "<div class=\"block\"><h3>Prompt</h3><pre>{}</pre></div>",
            escape_html(prompt)
        );
        out.push_str("<div class=\"block\"><h3>Outputs</h3>");
        let outputs = run
            .get("outputs")
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice);
        if outputs.is_empty() {
            out.push_str("<p class=\"muted\">No output files.</p>");
        }
        for file in outputs {
            render_file(&mut out, file);
        }
        out.push_str("</div>");
        match run.get("grading") {
            Some(grading) if grading.is_object() => render_grades(&mut out, grading),
            _ => {}
        }
        let _ = write!(
            out,
            "<div class=\"block\"><h3>Feedback</h3><input type=\"hidden\" name=\"run-{index}\" value=\"{}\"><textarea name=\"feedback-{index}\" placeholder=\"What is wrong, missing, risky, or good about this output?\"></textarea></div></section>",
            escape_html(id)
        );
    }
    out.push_str(
        "<p><button type=\"submit\">Submit Reviews</button></p></main></form></body></html>",
    );
    out
}

/// Decode an `application/x-www-form-urlencoded` component (`+` is a space,
/// `%XX` is a byte). Invalid escapes are kept literally; invalid UTF-8 is
/// replaced.
pub fn form_decode(component: &str) -> String {
    let bytes = component.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'+' => decoded.push(b' '),
            b'%' if index + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3])
                    .ok()
                    .and_then(|pair| u8::from_str_radix(pair, 16).ok());
                match hex {
                    Some(byte) => {
                        decoded.push(byte);
                        index += 2;
                    }
                    None => decoded.push(b'%'),
                }
            }
            byte => decoded.push(byte),
        }
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Build the feedback document from a submitted form body. Each review is
/// taken from a `run-N` hidden field and its `feedback-N` textarea.
pub fn feedback_from_form(body: &str) -> Value {
    let mut runs: Vec<(usize, String)> = Vec::new();
    let mut feedback: Vec<(usize, String)> = Vec::new();
    for pair in body.split('&').filter(|pair| !pair.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = form_decode(key);
        let value = form_decode(value);
        if let Some(index) = key.strip_prefix("run-").and_then(|n| n.parse().ok()) {
            runs.push((index, value));
        } else if let Some(index) = key.strip_prefix("feedback-").and_then(|n| n.parse().ok()) {
            feedback.push((index, value));
        }
    }
    runs.sort_by_key(|(index, _)| *index);
    let reviews: Vec<Value> = runs
        .into_iter()
        .map(|(index, run_id)| {
            let text = feedback
                .iter()
                .find(|(slot, _)| *slot == index)
                .map(|(_, text)| text.as_str())
                .unwrap_or("");
            json!({"run_id": run_id, "feedback": text})
        })
        .collect();
    json!({"status": "complete", "reviews": reviews})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_decode_handles_plus_percent_and_bad_escapes() {
        assert_eq!(form_decode("a+b%20c%0A"), "a b c\n");
        assert_eq!(form_decode("100%"), "100%");
        assert_eq!(form_decode("%zz"), "%zz");
    }

    #[test]
    fn feedback_from_form_pairs_each_run_with_its_textarea() {
        let body = "run-1=b%2Fc&feedback-1=second+note&run-0=a&feedback-0=first%20note";
        let feedback = feedback_from_form(body);
        assert_eq!(feedback["status"], "complete");
        assert_eq!(
            feedback["reviews"],
            json!([
                {"run_id": "a", "feedback": "first note"},
                {"run_id": "b/c", "feedback": "second note"}
            ])
        );
    }

    #[test]
    fn rendered_page_has_no_script_or_inline_handlers() {
        let data = json!({
            "skill_name": "demo",
            "runs": [{
                "id": "run-a",
                "prompt": "<b>hi</b>",
                "outputs": [{"name": "out.txt", "type": "text", "content": "x < y"}],
                "grading": {"expectations": [{"text": "t", "passed": true, "evidence": "e"}]}
            }]
        });
        let page = render_page(&data);
        assert!(!page.contains("<script"));
        assert!(!page.to_ascii_lowercase().contains(" onclick"));
        assert!(page.contains("&lt;b&gt;hi&lt;/b&gt;"));
        assert!(page.contains("x &lt; y"));
        assert!(page.contains("name=\"feedback-0\""));
        assert!(page.contains("action=\"/api/feedback\""));
    }
}
