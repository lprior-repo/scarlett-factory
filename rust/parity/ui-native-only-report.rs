// UI native-only smoke test reporter.
// Analyzes captured browser requests and generates a gap report.
//
// Usage: cargo run --bin ui-native-only-report -- <input.jsonl> <output.md> [app_path]

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader};

struct Request {
    page: String,
    method: String,
    url: String,
    status: Option<u16>,
    failed: bool,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let input = &args[1];
    let output = &args[2];
    let app_path = args.get(3).map(|s| s.as_str());

    // Read captured requests
    let file = File::open(input)?;
    let reader = BufReader::new(file);
    let mut requests = Vec::new();
    for line in reader.lines() {
        let line = line?;
        if line.is_empty() {
            continue;
        }
        let row: serde_json::Value = serde_json::from_str(&line)?;
        let req = Request {
            page: row["page"].as_str().unwrap_or("unknown").to_string(),
            method: row["method"].as_str().unwrap_or("GET").to_string(),
            url: row["url"].as_str().unwrap_or("").to_string(),
            status: None,
            failed: false,
        };
        requests.push(req);
    }

    // Analyze requests
    let mut failed = Vec::new();
    for req in &requests {
        let path = url_path(&req.url);
        let is_favicon = path == "/favicon.ico";
        let is_builds_404 = path.ends_with("/environment/builds") && req.status == Some(404);
        if req.failed || req.status.is_none() || (req.status >= Some(400) && !is_favicon && !is_builds_404) {
            failed.push(req);
        }
    }

    // Group failures by route
    let mut grouped: HashMap<String, RouteGroup> = HashMap::new();
    for req in &failed {
        let key = format!("{} {}", req.method, url_path(&req.url));
        let entry = grouped.entry(key).or_insert(RouteGroup {
            method: req.method.clone(),
            path: url_path(&req.url),
            pages: Vec::new(),
            count: 0,
        });
        if !entry.pages.contains(&req.page) {
            entry.pages.push(req.page.clone());
        }
        entry.count += 1;
    }

    // Sort by severity
    let mut results: Vec<RouteGroup> = grouped.into_values().collect();
    results.sort_by(|a, b| b.count.cmp(&a.count));

    // Generate markdown report
    let mut report = String::new();
    report.push_str("# UI Native-Only Smoke Test Report\n\n");
    report.push_str("## Failed Routes\n\n");

    if results.is_empty() {
        report.push_str("All routes succeeded.\n\n");
    } else {
        report.push_str("| # | Route | Pages | Count |\n");
        report.push_str("|---|-------|-------|-------|\n");
        for (i, g) in results.iter().enumerate() {
            report.push_str(&format!(
                "| {} | `{}` | {} | {} |\n",
                i + 1,
                g.path,
                g.pages.join("<br>"),
                g.count
            ));
        }
    }

    std::fs::write(output, report)?;
    println!("Report written to {}", output);
    println!("Captured {} requests, {} failed", requests.len(), failed.len());
    Ok(())
}

fn url_path(url: &str) -> String {
    let url = url.strip_prefix("http://").unwrap_or(url);
    let url = url.strip_prefix("https://").unwrap_or(url);
    if let Some(pos) = url.find('/') {
        return url[pos + 1..].to_string();
    }
    url.to_string()
}

struct RouteGroup {
    method: String,
    path: String,
    pages: Vec<String>,
    count: u32,
}