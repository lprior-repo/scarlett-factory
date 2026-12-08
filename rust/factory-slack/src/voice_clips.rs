//! Pure decisions around voice-clip transcription in `integrations/slack`
//! (`voice-clips.js`: `voiceClipFailureCard`; `slack.js`: `acknowledgeReceipt`
//! and `transcribeBatch`).
//!
//! The clip transcription itself (download, provider call, timeout, and
//! settings lookup) is the transcription slice and is not ported here: callers
//! supply the resulting [`ClipReport`]. The settings link is supplied by the
//! caller as well, because its origin comes from the environment.

/// The repair a failed clip suggests. `None` means no next step is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fix {
    Settings,
    Retry,
    Shorter,
    Rerecord,
    None,
}

/// One clip that did not transcribe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipFailure {
    pub reason: String,
    pub fix: Fix,
}

/// What `transcribeVoiceClips` reports for a batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipReport {
    pub transcribed: usize,
    pub failures: Vec<ClipFailure>,
    pub settings_factory_id: Option<String>,
}

/// A rendered card child: a text block, or an `Actions` row of link buttons
/// (the settings link is `Actions([LinkButton(…)])` in the JS).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CardChild {
    Text(String),
    Actions(Vec<LinkButton>),
}

/// A link button in an `Actions` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkButton {
    pub url: String,
    pub label: String,
}

/// The failure card posted ephemerally to the sender.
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

/// Distinct values in first-seen order, as JS `[...new Set(…)]` yields them.
fn distinct<T: PartialEq + Clone>(values: impl Iterator<Item = T>) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    for value in values {
        if !out.contains(&value) {
            out.push(value);
        }
    }
    out
}

/// `voiceClipFailureCard`. `settings_url` is the voice settings link for the
/// settings factory; it is attached only when a clip needs settings and the
/// caller has a link to offer.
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

/// `acknowledgeReceipt` returns without starting the typing status only when
/// the adapter sets `typingStatus: false`.
pub fn sends_early_typing(typing_status_disabled: bool) -> bool {
    !typing_status_disabled
}

/// What `transcribeBatch` does once the clip report is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchDecision {
    /// Post the failure card ephemerally to the sender.
    pub post_failure_card: bool,
    /// Continue to the default handler (the message is dispatched).
    pub proceed: bool,
    /// Clear the typing status (`startTyping("")`) because nothing dispatches.
    pub clear_typing: bool,
}

/// `transcribeBatch` after `transcribeVoiceClips`. `batch_has_content` is true
/// when any message in the batch has attachments or typed text.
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
