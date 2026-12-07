//! Quality reviews of a planner task: contracts, test design and adversarial.

use serde_json::Value;

/// Result of one review pass; `findings` are issues or attacks, `advice` recommendations or improvements.
pub struct Review {
    pub score: i64,
    pub findings: Vec<String>,
    pub advice: Vec<String>,
}

impl Review {
    pub fn grade(&self) -> &'static str {
        grade(self.score)
    }
}

pub fn grade(score: i64) -> &'static str {
    match score {
        90.. => "A",
        80..=89 => "B",
        70..=79 => "C",
        60..=69 => "D",
        _ => "F",
    }
}

/// Mean of the three review scores, rounded half away from zero (nushell `math round`).
pub fn overall(scores: [i64; 3]) -> i64 {
    let total: i64 = scores.iter().sum();
    (total as f64 / 3.0).round() as i64
}

fn has(value: &Value, key: &str) -> bool {
    value.as_object().is_some_and(|map| map.contains_key(key))
}

fn items(value: Option<&Value>) -> Vec<&Value> {
    match value {
        Some(Value::Array(list)) => list.iter().collect(),
        _ => Vec::new(),
    }
}

fn count(value: Option<&Value>) -> usize {
    match value {
        Some(Value::Array(list)) => list.len(),
        Some(Value::Object(map)) => map.len(),
        _ => 0,
    }
}

fn mentions(value: &Value, needles: &[&str]) -> bool {
    let text = value.as_str().unwrap_or("");
    needles.iter().any(|needle| text.contains(needle))
}

fn json_has(value: &Value, needles: &[&str]) -> bool {
    let text = serde_json::to_string(value).unwrap_or_default();
    needles.iter().any(|needle| text.contains(needle))
}

struct Tally {
    score: i64,
    findings: Vec<String>,
    advice: Vec<String>,
}

impl Tally {
    fn new() -> Self {
        Self {
            score: 100,
            findings: Vec::new(),
            advice: Vec::new(),
        }
    }

    fn hit(&mut self, cost: i64, finding: impl Into<String>, advice: &str) {
        self.score -= cost;
        self.findings.push(finding.into());
        self.advice.push(advice.to_owned());
    }

    fn finish(self) -> Review {
        Review {
            score: self.score,
            findings: self.findings,
            advice: self.advice,
        }
    }
}

pub fn review_contracts(task: &Value) -> Review {
    let mut tally = Tally::new();
    let Some(contracts) = task.get("contracts").filter(|_| has(task, "contracts")) else {
        return Review {
            score: 0,
            findings: vec!["No contracts defined - violates Design by Contract principle".into()],
            advice: vec!["Define contracts: preconditions (what must be true before), postconditions (what must be true after), invariants (always true)".into()],
        };
    };

    if count(contracts.get("preconditions")) == 0 {
        tally.hit(
            30,
            "Missing preconditions - what must be true before this runs?",
            "Define preconditions: required inputs, system state, environment assumptions",
        );
    } else {
        for pre in items(contracts.get("preconditions")) {
            if mentions(pre, &["valid", "correct"]) {
                tally.hit(
                    5,
                    format!("Vague precondition: '{}'", pre.as_str().unwrap_or("")),
                    "Be specific: 'File exists at ~/.config/app.toml' not 'Config is valid'",
                );
            }
        }
    }

    if count(contracts.get("postconditions")) == 0 {
        tally.hit(
            30,
            "Missing postconditions - what is guaranteed after execution?",
            "Define postconditions: state changes, return guarantees, side effects",
        );
    } else {
        for post in items(contracts.get("postconditions")) {
            if mentions(post, &["success", "works"]) {
                tally.hit(5, format!("Vague postcondition: '{}'", post.as_str().unwrap_or("")), "Be measurable: 'Exit code is 0 and token exists in keyring' not 'Operation succeeds'");
            }
        }
    }

    if count(contracts.get("invariants")) == 0 {
        tally.hit(
            30,
            "Missing invariants - what must always hold true?",
            "Define invariants: security properties, data integrity, consistency guarantees",
        );
    } else if count(contracts.get("invariants")) < 2 {
        tally.hit(10, "Only one invariant defined - usually need 2-3 critical properties", "Add invariants like: 'Passwords never in logs', 'All timestamps ISO8601', 'Exit codes follow AGENTS.md'");
    }

    match task.get("tests").filter(|_| has(task, "tests")) {
        Some(tests) => {
            if !has(tests, "contract") {
                tally.hit(15, "Contracts defined but no contract tests to verify them", "Add contract tests: test_precondition_X, test_postcondition_Y, test_invariant_Z");
            }
            if has(tests, "error") {
                let violation = items(tests.get("error"))
                    .into_iter()
                    .any(|t| mentions(t, &["precondition", "invalid input", "missing"]));
                if !violation {
                    tally.hit(10, "No tests for precondition violations - what happens when assumptions break?", "Test precondition failures: 'When file missing returns exit 4', 'When invalid input returns exit 3'");
                }
            }
        }
        None => tally.hit(
            20,
            "No tests at all - contracts are not verified",
            "Add contract verification tests",
        ),
    }
    tally.finish()
}

pub fn review_test_design(task: &Value) -> Review {
    let mut tally = Tally::new();
    let tests = task.get("tests").filter(|_| has(task, "tests"));

    if let Some(tests) = tests {
        if has(tests, "happy") {
            if count(tests.get("happy")) < 2 {
                tally.hit(
                    10,
                    "Insufficient happy path coverage - need at least 2 scenarios",
                    "Add more happy path tests covering different input variations",
                );
            }
        } else {
            tally.hit(
                30,
                "Missing happy path tests",
                "Define at least 2 happy path test scenarios",
            );
        }
        if has(tests, "error") {
            if count(tests.get("error")) < 2 {
                tally.hit(10, "Insufficient error path coverage", "Add tests for different error conditions (invalid input, missing resources, network failures)");
            }
        } else {
            tally.hit(
                30,
                "Missing error path tests - violates 'Design for Failure' principle",
                "Add error path tests: test how system fails, not just how it succeeds",
            );
        }
        if !has(tests, "edge") || count(tests.get("edge")) < 1 {
            tally.hit(
                15,
                "Missing edge case tests",
                "Add edge cases: empty input, very large input, boundary values, concurrent access",
            );
        }
    } else {
        tally.score = 0;
        tally
            .findings
            .push("No test strategy defined at all".into());
        tally
            .advice
            .push("Define comprehensive test strategy with happy, error, and edge cases".into());
    }

    if let Some(tests) = tests {
        for test in items(tests.get("happy")) {
            if mentions(test, &["works", "succeeds"]) {
                tally.hit(5, format!("Vague test description: '{}'", test.as_str().unwrap_or("")), "Make tests specific: 'User with valid credentials receives 200 OK and JWT token' not 'login works'");
            }
        }
        if json_has(tests, &["mock", "stub"]) {
            tally.hit(
                20,
                "Tests use mocks/stubs - reduces confidence",
                "Replace mocks with real test data and real command execution",
            );
        }
    }

    if has(task, "contracts") && !tests.is_some_and(|tests| has(tests, "contract")) {
        tally.hit(
            10,
            "Contracts defined but no contract tests",
            "Add contract tests that verify preconditions and postconditions",
        );
    }

    if let Some(tests) = tests {
        let has_unit = has(tests, "happy") || has(tests, "error");
        let has_e2e = has(task, "e2e") || has(task, "integration");
        if has_e2e && !has_unit {
            tally.hit(
                15,
                "Only E2E tests defined - violates test pyramid",
                "Add unit tests for fast feedback, use E2E for integration validation",
            );
        }
        if json_has(tests, &["example.com", "test@test.com", "foo"]) {
            tally.hit(
                10,
                "Generic test data (example.com, foo) reduces realism",
                "Use realistic test data from actual domain",
            );
        }
    }
    tally.finish()
}

pub fn adversarial_review(task: &Value) -> Review {
    let mut tally = Tally::new();
    let ears = task.get("ears").filter(|_| has(task, "ears"));

    if let Some(ears) = ears {
        for req in items(ears.get("ubiquitous")) {
            if mentions(req, &["correctly", "properly", "successfully"]) {
                tally.hit(10, format!("Weasel word in requirement: '{}' - what does 'correctly' mean?", req.as_str().unwrap_or("")), "Replace vague adverbs with measurable criteria: 'returns exit 0' not 'works correctly'");
            }
        }
    }

    match ears.filter(|ears| has(ears, "unwanted")) {
        Some(ears) => {
            if count(ears.get("unwanted")) < 2 {
                tally.hit(15, "Insufficient unwanted behaviors - only considering happy paths", "Think like an attacker: What breaks? What crashes? What leaks data? Add 3-5 unwanted behaviors");
            }
        }
        None => tally.hit(
            30,
            "No unwanted behaviors defined - NOT thinking about failure modes",
            "Add UNWANTED section: 'IF X SHALL NOT Y BECAUSE Z' - define what must NEVER happen",
        ),
    }

    if count(task.get("inversions")) == 0 {
        tally.hit(25, "No inversion analysis - not thinking about what could go wrong", "Invert: What causes security failures? Usability failures? Data corruption? Integration breakage?");
    }

    let tests = task.get("tests").filter(|_| has(task, "tests"));
    if let Some(tests) = tests
        && json_has(tests, &["example", "placeholder", "TODO"])
    {
        tally.hit(
            20,
            "Tests use placeholder data - won't catch real bugs",
            "Use REAL data: actual commands, actual error messages, actual file paths",
        );
    }

    if count(task.get("research")) == 0 {
        tally.hit(15, "No research requirements - will hallucinate instead of reading existing code", "Add research: files to read, patterns to find, prior art to examine - READ before WRITE");
    }

    if let Some(implementation) = task
        .get("implementation")
        .filter(|_| has(task, "implementation"))
        && !(has(implementation, "phase_1") && has(implementation, "phase_2"))
    {
        tally.hit(
            10,
            "Implementation phases don't enforce TDD - tests might come after code",
            "Enforce TDD: Phase 1 = write failing tests, Phase 2 = implement to pass tests",
        );
    }

    if !has(task, "anti_hallucination") {
        tally.hit(
            15,
            "No anti-hallucination rules - AI will invent APIs that don't exist",
            "Add read-before-write rules, list APIs that exist, forbid placeholder values",
        );
    }

    if let Some(tests) = tests {
        let total =
            count(tests.get("happy")) + count(tests.get("error")) + count(tests.get("edge"));
        if total < 5 {
            tally.hit(
                15,
                format!("Only {total} tests defined - likely incomplete coverage"),
                "Add more tests: aim for 2-3 happy paths, 2-3 error paths, 2-3 edge cases minimum",
            );
        }
    }
    tally.finish()
}
