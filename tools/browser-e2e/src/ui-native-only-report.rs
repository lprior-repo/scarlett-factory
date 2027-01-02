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
    let [_, input, output] = args.as_slice() else {
        return Err("usage: ui-native-only-report INPUT OUTPUT".into());
    };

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
            status: row["status"].as_u64().map(u16::try_from).transpose()?,
            failed: row["failed"].as_bool().unwrap_or(false),
        };
        requests.push(req);
    }

    let mut failed = Vec::new();
    for req in &requests {
        let path = url_path(&req.url);
        let is_missing_favicon = path == "favicon.ico" && req.status == Some(404);
        if !is_missing_favicon && (req.failed || req.status.is_none() || req.status >= Some(400)) {
            failed.push(req);
        }
    }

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

    let mut results: Vec<RouteGroup> = grouped.into_values().collect();
    results.sort_unstable_by(|left, right| {
        right
            .count
            .cmp(&left.count)
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.method.cmp(&right.method))
    });

    let mut report = String::new();
    report.push_str("# UI Native-Only Smoke Test Report\n\n");
    report.push_str("## Failed Routes\n\n");

    if results.is_empty() {
        report.push_str(no_failed_routes_message(requests.is_empty()));
    } else {
        report.push_str("| # | Route | Pages | Count |\n");
        report.push_str("|---|-------|-------|-------|\n");
        for (i, g) in results.iter().enumerate() {
            report.push_str(&format!(
                "| {} | `{} {}` | {} | {} |\n",
                i + 1,
                g.method,
                g.path,
                g.pages.join("<br>"),
                g.count
            ));
        }
    }

    std::fs::write(output, report)?;
    println!("Report written to {}", output);
    println!(
        "Captured {} requests, {} failed",
        requests.len(),
        failed.len()
    );
    if requests.is_empty() {
        return Err("no browser requests recorded".into());
    }
    if !failed.is_empty() {
        return Err(format!("{} browser requests failed", failed.len()).into());
    }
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

fn no_failed_routes_message(no_requests: bool) -> &'static str {
    if no_requests {
        "No requests recorded; route success was not verified.\n\n"
    } else {
        "All routes succeeded.\n\n"
    }
}

#[cfg(test)]
mod tests {
    use super::no_failed_routes_message;

    #[test]
    fn empty_request_report_does_not_claim_success() {
        assert_eq!(
            no_failed_routes_message(true),
            "No requests recorded; route success was not verified.\n\n"
        );
    }

    #[test]
    fn nonempty_success_report_preserves_message() {
        assert_eq!(no_failed_routes_message(false), "All routes succeeded.\n\n");
    }
}
