use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write;
use std::sync::OnceLock;

const OPENAPI: &str = include_str!(concat!(env!("OUT_DIR"), "/factory-openapi.json"));
const METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

pub(super) fn page() -> &'static str {
    static PAGE: OnceLock<String> = OnceLock::new();
    PAGE.get_or_init(|| render(OPENAPI))
}

fn escape(text: &str) -> String {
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

fn render(document: &str) -> String {
    let document: Value = serde_json::from_str(document).unwrap_or(Value::Null);
    let title = document["info"]["title"].as_str().unwrap_or("Scarlett API");
    let mut groups: BTreeMap<&str, Vec<(&str, &str, &str)>> = BTreeMap::new();
    if let Some(paths) = document["paths"].as_object() {
        for (path, item) in paths {
            for method in METHODS {
                let Some(operation) = item.get(method) else {
                    continue;
                };
                let tag = operation["tags"][0].as_str().unwrap_or("Other");
                let summary = operation["summary"].as_str().unwrap_or("");
                groups
                    .entry(tag)
                    .or_default()
                    .push((method, path, summary));
            }
        }
    }
    let mut html = format!(
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{title} reference</title>\n<style>\n\
         body{{font-family:system-ui,sans-serif;max-width:60rem;margin:2rem auto;padding:0 1rem;\
         background:#09090b;color:#e4e4e7}}\n\
         a{{color:#93c5fd}}h2{{margin-top:2rem;border-bottom:1px solid #3f3f46}}\n\
         table{{border-collapse:collapse;width:100%}}td{{padding:.25rem .5rem;vertical-align:top}}\n\
         .m{{font:600 .75rem ui-monospace,monospace;text-transform:uppercase;width:5rem}}\n\
         .p{{font-family:ui-monospace,monospace;word-break:break-all}}\n\
         </style>\n</head>\n<body>\n<h1>{title}</h1>\n\
         <p>Every operation of the native server, grouped by area. \
         The machine-readable description is at <a href=\"/api/openapi.json\">/api/openapi.json</a>.</p>\n",
        title = escape(title)
    );
    for (tag, operations) in &groups {
        let _ = write!(html, "<h2>{}</h2>\n<table>\n", escape(tag));
        for (method, path, summary) in operations {
            let _ = writeln!(
                html,
                "<tr><td class=\"m\">{method}</td><td class=\"p\">{}</td><td>{}</td></tr>",
                escape(path),
                escape(summary)
            );
        }
        html.push_str("</table>\n");
    }
    html.push_str("</body>\n</html>\n");
    html
}

#[cfg(test)]
mod tests {
    use super::render;

    #[test]
    fn operations_are_grouped_by_tag_and_text_is_escaped() {
        let html = render(
            r#"{"info":{"title":"T <x>"},"paths":{
              "/a":{"get":{"summary":"List <a>","tags":["Agents"]},"post":{"summary":"Make","tags":["Agents"]}},
              "/b":{"delete":{"summary":"Drop"}}}}"#,
        );
        assert!(html.contains("<h1>T &lt;x&gt;</h1>"), "{html}");
        assert!(html.contains("<h2>Agents</h2>"), "{html}");
        assert!(html.contains("<h2>Other</h2>"), "{html}");
        assert!(
            html.contains(r#"<td class="m">get</td><td class="p">/a</td><td>List &lt;a&gt;</td>"#),
            "{html}"
        );
        assert!(html.contains(r#"<td class="m">delete</td><td class="p">/b</td>"#), "{html}");
        assert!(!html.contains("<script"), "{html}");
    }
}
