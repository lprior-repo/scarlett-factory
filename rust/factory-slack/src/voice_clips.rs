#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    Settings,
    Retry,
    Shorter,
    Rerecord,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipFailure {
    pub reason: String,
    pub fix: Fix,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipReport {
    pub transcribed: usize,
    pub failures: Vec<ClipFailure>,
    pub settings_factory_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardChild {
    Text(String),
    Actions(Vec<LinkButton>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkButton {
    pub url: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureCard {
    pub title: String,
    pub children: Vec<CardChild>,
}

fn next_step(fix: Fix, retry_hint: &str) -> Option<String> {
    match fix {
        Fix::Settings => Some(format!("Once that's fixed, {retry_hint} with the clip.")),
        Fix::Retry => Some(format!("Wait a moment, then {retry_hint} with the clip.")),
        Fix::Shorter => Some("Record a shorter clip, or type your message instead.".to_owned()),
        Fix::Rerecord => Some("Record the clip again.".to_owned()),
        Fix::None => None,
    }
}

fn distinct<T: PartialEq + Clone>(values: impl Iterator<Item = T>) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    for value in values {
        if !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

pub fn failure_card(
    report: &ClipReport,
    retry_hint: &str,
    settings_url: Option<String>,
) -> FailureCard {
    let reasons = distinct(report.failures.iter().map(|failure| failure.reason.clone()));
    let fixes = distinct(report.failures.iter().map(|failure| failure.fix));
    let steps: Vec<String> = fixes
        .iter()
        .filter_map(|fix| next_step(*fix, retry_hint))
        .collect();
    let title = if report.failures.len() == 1 {
        "Voice clip not transcribed".to_owned()
    } else {
        format!("{} voice clips not transcribed", report.failures.len())
    };
    let mut children = vec![CardChild::Text(reasons.join("\n"))];
    if !steps.is_empty() {
        children.push(CardChild::Text(steps.join(" ")));
    }
    let needs_settings = fixes.contains(&Fix::Settings) && report.settings_factory_id.is_some();
    if let (true, Some(url)) = (needs_settings, settings_url) {
        children.push(CardChild::Actions(vec![LinkButton {
            url,
            label: "Open voice settings".to_owned(),
        }]));
    }
    FailureCard { title, children }
}

pub fn sends_early_typing(typing_status_disabled: bool) -> bool {
    !typing_status_disabled
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchDecision {
    pub post_failure_card: bool,
    pub proceed: bool,
    pub clear_typing: bool,
}

pub fn batch_decision(
    report: &ClipReport,
    batch_has_content: bool,
    typing_status_disabled: bool,
) -> BatchDecision {
    if report.failures.is_empty() {
        return BatchDecision {
            post_failure_card: false,
            proceed: true,
            clear_typing: false,
        };
    }
    if report.transcribed > 0 || batch_has_content {
        return BatchDecision {
            post_failure_card: true,
            proceed: true,
            clear_typing: false,
        };
    }
    BatchDecision {
        post_failure_card: true,
        proceed: false,
        clear_typing: !typing_status_disabled,
    }
}
