//! Port of `rust/tools/check-native-reads.py`: compares safe local GET route
//! statuses from the checked-in Scarlett API census
//! (`rust/parity/scarlett-api-census.md`) against the live loopback app. Only
//! `| GET |` rows with effect `Read`, no live LLM dependency, and no skipped
//! path parts are probed; path parameters are replaced with `probe`.
//! `--local-integrations` rewrites expectations for observability and
//! provider routes the local stack serves directly. Prints per-route diffs
//! and fails when any status differs from the census.

use std::time::Duration;

use crate::client::Client;

const DEFAULT_PORT: u16 = 4112;
const DEFAULT_TIMEOUT_SECS: f64 = 4.0;
/// Census location relative to the crate manifest directory
/// (`rust/tools/native-smoke` -> repo root -> `rust/parity`).
const CENSUS_PATH: &str = "../../parity/scarlett-api-census.md";
const SKIP_PATH_PARTS: [&str; 6] = [
    "/stream",
    "/voice/",
    "/speakers",
    "/auth/sso/callback",
    "/skills/popular",
    "/skills-sh/popular",
];
const LOCAL_INTEGRATION_STATUSES: [(&str, u16); 13] = [
    ("/api/observability/traces", 200),
    ("/api/observability/traces/light", 200),
    ("/api/observability/branches", 200),
    ("/api/observability/logs", 200),
    ("/api/observability/metrics", 200),
    ("/api/observability/scores", 200),
    ("/api/observability/feedback", 200),
    ("/api/observability/discovery/metric-names", 200),
    ("/api/observability/discovery/entity-types", 200),
    ("/api/observability/discovery/entity-names", 200),
    ("/api/observability/discovery/service-names", 200),
    ("/api/observability/discovery/environments", 200),
    ("/api/observability/discovery/tags", 200),
];
const LOCAL_MISSING_TRACE_DETAILS: [&str; 5] = [
    "/api/observability/traces/probe",
    "/api/observability/traces/probe/light",
    "/api/observability/traces/probe/trajectory",
    "/api/observability/traces/probe/spans/probe",
    "/api/observability/traces/probe/branches/probe",
];
const SCORE_DETAIL_ROUTES: [&str; 2] = [
    "/api/observability/scores/:scoreId",
    "/api/observability/feedback/:feedbackId",
];
const PROVIDER_ROUTE_PREFIXES: [&str; 2] = ["/api/tool-providers", "/api/processor-providers"];

struct Options {
    port: u16,
    timeout: Duration,
    local_integrations: bool,
}

struct Route {
    path: String,
    probe_path: String,
    expected: u16,
}

enum Actual {
    Status(u16),
    Error(String),
}

struct Difference {
    route: String,
    expected: u16,
    actual: Actual,
}

enum Group {
    Observability,
    Providers,
    Other,
}

#[derive(Default)]
struct GroupCount {
    matched: usize,
    total: usize,
}

#[derive(Default)]
struct GroupTally {
    observability: GroupCount,
    providers: GroupCount,
    other: GroupCount,
}

#[derive(Default)]
struct StatusCounts {
    two_xx: usize,
    four_xx: usize,
    five_xx: usize,
    other: usize,
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let options = parse_args(args)?;
    let census = census_text()?;
    let routes = read_routes(&census);
    let client = Client::new(options.port, options.timeout)?;
    let mut differences: Vec<Difference> = Vec::new();
    let mut statuses = StatusCounts::default();
    let mut groups = GroupTally::default();
    for route in &routes {
        let expected = expected_for(route, options.local_integrations);
        let actual = match client.get(&route.probe_path) {
            Ok(response) => Actual::Status(response.status),
            Err(error) => Actual::Error(error),
        };
        statuses.record(&actual);
        groups.record(group_of(&route.path), actual.matches(expected));
        if !actual.matches(expected) {
            differences.push(Difference {
                route: route.path.clone(),
                expected,
                actual,
            });
        }
    }
    print_summary(routes.len(), &differences, &groups, &statuses, options.port);
    if differences.is_empty() {
        Ok(())
    } else {
        Err(format!("{} route status differences", differences.len()))
    }
}

fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut options = Options {
        port: DEFAULT_PORT,
        timeout: Duration::from_secs_f64(DEFAULT_TIMEOUT_SECS),
        local_integrations: false,
    };
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        if let Some(value) = arg.strip_prefix("--port=") {
            options.port = parse_port(value)?;
        } else if arg == "--port" {
            index += 1;
            options.port = parse_port(value_at(args, index, "--port")?)?;
        } else if let Some(value) = arg.strip_prefix("--timeout=") {
            options.timeout = parse_timeout(value)?;
        } else if arg == "--timeout" {
            index += 1;
            options.timeout = parse_timeout(value_at(args, index, "--timeout")?)?;
        } else if arg == "--local-integrations" {
            options.local_integrations = true;
        } else {
            return Err(format!("unrecognized argument: {arg}"));
        }
        index += 1;
    }
    Ok(options)
}

fn value_at<'a>(args: &'a [String], index: usize, name: &str) -> Result<&'a str, String> {
    args.get(index)
        .map(String::as_str)
        .ok_or_else(|| format!("{name} requires a value"))
}

fn parse_port(text: &str) -> Result<u16, String> {
    let port: u16 = text
        .parse()
        .map_err(|_| format!("--port must be between 1 and 65535, got {text}"))?;
    if port == 0 {
        return Err(format!("--port must be between 1 and 65535, got {text}"));
    }
    Ok(port)
}

fn parse_timeout(text: &str) -> Result<Duration, String> {
    let seconds: f64 = text
        .parse()
        .map_err(|_| format!("invalid timeout: {text}"))?;
    if seconds.is_nan() || seconds < 0.0 {
        return Err(format!("invalid timeout: {text}"));
    }
    Ok(Duration::from_secs_f64(seconds))
}

fn census_text() -> Result<String, String> {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = manifest.join(CENSUS_PATH);
    std::fs::read_to_string(&path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))
}

fn read_routes(census: &str) -> Vec<Route> {
    census.lines().filter_map(parse_route_line).collect()
}

fn parse_route_line(line: &str) -> Option<Route> {
    if !line.starts_with("| GET |") || !line.contains("| Read |") {
        return None;
    }
    let columns: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
    if columns.len() < 6 {
        return None;
    }
    let path = columns.get(1)?.trim_matches('`').to_owned();
    if !path.starts_with("/api/") || columns.get(4).is_some_and(|column| *column == "Y") {
        return None;
    }
    if SKIP_PATH_PARTS.iter().any(|part| path.contains(part)) {
        return None;
    }
    let expected = columns.get(5)?.parse::<u16>().ok()?;
    Some(Route {
        probe_path: probe_path(&path),
        path,
        expected,
    })
}

/// Mirrors `re.sub(r":[^/]+", "probe", path)`: every `:parameter` segment
/// becomes `probe`; a bare trailing colon with no parameter stays literal.
fn probe_path(path: &str) -> String {
    let mut probe = String::with_capacity(path.len());
    let mut chars = path.chars().peekable();
    while let Some(character) = chars.next() {
        if character != ':' {
            probe.push(character);
            continue;
        }
        let mut parameter = String::new();
        while let Some(&next) = chars.peek() {
            if next == '/' {
                break;
            }
            parameter.push(next);
            chars.next();
        }
        if parameter.is_empty() {
            probe.push(':');
        } else {
            probe.push_str("probe");
        }
    }
    probe
}

fn expected_for(route: &Route, local_integrations: bool) -> u16 {
    if !local_integrations || route.expected < 500 {
        return route.expected;
    }
    if let Some(&(_, status)) = LOCAL_INTEGRATION_STATUSES
        .iter()
        .find(|(path, _)| *path == route.path)
    {
        return status;
    }
    if LOCAL_MISSING_TRACE_DETAILS.contains(&route.probe_path.as_str()) {
        return 404;
    }
    if SCORE_DETAIL_ROUTES.contains(&route.path.as_str()) {
        return 200;
    }
    if PROVIDER_ROUTE_PREFIXES
        .iter()
        .any(|prefix| route.path.starts_with(prefix))
    {
        return if route.path.contains(':') { 404 } else { 200 };
    }
    route.expected
}

fn group_of(path: &str) -> Group {
    if path.starts_with("/api/observability/") {
        Group::Observability
    } else if path.contains("providers") {
        Group::Providers
    } else {
        Group::Other
    }
}

fn print_summary(
    total: usize,
    differences: &[Difference],
    groups: &GroupTally,
    statuses: &StatusCounts,
    port: u16,
) {
    println!("Probed {total} safe local GET routes on 127.0.0.1:{port}.");
    println!(
        "Status matches: {}; differences: {}.",
        total.saturating_sub(differences.len()),
        differences.len()
    );
    let tallies = [
        ("observability", &groups.observability),
        ("providers", &groups.providers),
        ("other", &groups.other),
    ];
    for (name, tally) in tallies {
        if tally.total > 0 {
            println!(
                "{name}: {}/{} statuses matched.",
                tally.matched, tally.total
            );
        }
    }
    println!(
        "Actual statuses: 2xx={}, 4xx={}, 5xx={}, other={}",
        statuses.two_xx, statuses.four_xx, statuses.five_xx, statuses.other
    );
    for difference in differences {
        println!(
            "DIFF expected={} actual={} route={}",
            difference.expected,
            difference.actual.display(),
            difference.route
        );
    }
}

impl Actual {
    fn matches(&self, expected: u16) -> bool {
        match self {
            Self::Status(status) => *status == expected,
            Self::Error(_) => false,
        }
    }

    fn display(&self) -> String {
        match self {
            Self::Status(status) => status.to_string(),
            Self::Error(error) => format!("ERR ({error})"),
        }
    }
}

impl StatusCounts {
    fn record(&mut self, actual: &Actual) {
        match actual {
            Actual::Status(status) => match status / 100 {
                2 => self.two_xx += 1,
                4 => self.four_xx += 1,
                5 => self.five_xx += 1,
                _ => self.other += 1,
            },
            Actual::Error(_) => self.other += 1,
        }
    }
}

impl GroupTally {
    fn record(&mut self, group: Group, matched: bool) {
        let tally = match group {
            Group::Observability => &mut self.observability,
            Group::Providers => &mut self.providers,
            Group::Other => &mut self.other,
        };
        tally.total += 1;
        if matched {
            tally.matched += 1;
        }
    }
}
