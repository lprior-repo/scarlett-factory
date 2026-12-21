use dioxus::prelude::*;
use serde::Deserialize;

use crate::{api, api::ApiError};

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Certificate {
    issued_by: String,
    approved: bool,
    unanimous_required: bool,
    evidence_complete: bool,
    reviewers_approved: usize,
    reviewers_total: usize,
    critical_count: usize,
    high_count: usize,
    workspace_fnv1a_digest: String,
    verdicts: Vec<Verdict>,
    remediation_tickets: Vec<Ticket>,
}

/// What a certificate establishes. Incomplete evidence is not an ordinary
/// review finding: the panel could not be fully assessed, so it is reported
/// separately from reviewers that completed and found issues.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Outcome {
    Approved,
    IncompleteEvidence,
    IssuesFound,
}

impl Outcome {
    pub(crate) fn heading(self) -> &'static str {
        match self {
            Self::Approved => "Approved",
            Self::IncompleteEvidence => "Review evidence incomplete",
            Self::IssuesFound => "Review found issues",
        }
    }
}

impl Certificate {
    fn outcome(&self) -> Outcome {
        if !self.evidence_complete {
            Outcome::IncompleteEvidence
        } else if self.is_approved() {
            Outcome::Approved
        } else {
            Outcome::IssuesFound
        }
    }

    /// Approval is shown only for a unanimous, evidence-complete certificate
    /// with no critical or high findings, matching the server's own check.
    fn is_approved(&self) -> bool {
        self.approved
            && self.unanimous_required
            && self.evidence_complete
            && self.reviewers_total > 0
            && self.reviewers_approved == self.reviewers_total
            && self.critical_count == 0
            && self.high_count == 0
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Verdict {
    reviewer: String,
    approved: bool,
    findings: Vec<Finding>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Finding {
    severity: String,
    message: String,
    file: String,
    remediation: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Ticket {
    severity: String,
    file: String,
    summary: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct State {
    enabled: bool,
    running: bool,
    certificate: Option<Certificate>,
    error: Option<String>,
}

async fn load() -> Result<State, ApiError> {
    api::get("/web/verification").await
}

pub(crate) async fn summary() -> Result<
    (
        bool,
        bool,
        Option<(Outcome, usize, usize, usize, usize)>,
        Option<String>,
    ),
    ApiError,
> {
    load().await.map(|state| {
        (
            state.enabled,
            state.running,
            state.certificate.map(|certificate| {
                (
                    certificate.outcome(),
                    certificate.reviewers_approved,
                    certificate.reviewers_total,
                    certificate.critical_count,
                    certificate.high_count,
                )
            }),
            state.error,
        )
    })
}

async fn review() -> Result<State, ApiError> {
    api::post("/web/verification/review", &serde_json::json!({})).await
}

#[component]
pub(super) fn Verification() -> Element {
    let mut state = use_resource(load);
    let mut busy = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let action = move |_| async move {
        if busy() {
            return;
        }
        busy.set(true);
        failure.set(None);
        match review().await {
            Ok(_) => state.restart(),
            Err(error) => {
                failure.set(Some(error.to_string()));
                // A refused or failed review changes the server state (for
                // example another review is already running); re-read it.
                state.restart();
            }
        }
        busy.set(false);
    };
    let refresh = move |_| state.restart();
    rsx! {
        section { class: "settings-group", "aria-labelledby": "settings-verification",
            h1 { id: "settings-verification", "Factory verification" }
            p { "Runs deterministic checks against the Verified Factory workspace and reports its latest certificate." }
            match &*state.read() {
                None => rsx! { p { role: "status", "Loading verification status…" } },
                Some(Err(error)) => rsx! {
                    p { class: "error", role: "alert", "Could not load verification status: {error}" }
                    button { r#type: "button", onclick: refresh, "Retry loading status" }
                },
                Some(Ok(value)) => rsx! {
                    if !value.enabled { p { role: "status", "Verification is disabled." } }
                    else if value.running { p { role: "status", "A verification review is running." } }
                    else { p { role: "status", if value.certificate.is_some() { "Latest verification result" } else { "No verification certificate yet." } } }
                    if let Some(error) = &value.error { p { class: "error", role: "alert", "{error}" } }
                    if let Some(cert) = &value.certificate {
                        h2 { "{cert.outcome().heading()}" }
                        if !cert.evidence_complete { p { class: "error", role: "alert", "Reviewer evidence is incomplete: the panel could not be fully assessed, so this certificate cannot approve the workspace." } }
                        p { "{cert.reviewers_approved} of {cert.reviewers_total} reviewers approved; {cert.critical_count} critical and {cert.high_count} high findings." }
                        p { "Issued by {cert.issued_by}. Workspace digest: {cert.workspace_fnv1a_digest}" }
                        h3 { "Reviewer findings" }
                        ul { for verdict in &cert.verdicts { li {
                            strong { "{verdict.reviewer}: " } if verdict.approved { "approved" } else { "needs work" }
                            for finding in &verdict.findings { p { strong { "{finding.severity} · {finding.file}: " } "{finding.message} Remediation: {finding.remediation}" } }
                        } } }
                        if !cert.remediation_tickets.is_empty() { h3 { "Remediation items" } ul { for ticket in &cert.remediation_tickets { li { strong { "{ticket.severity} · {ticket.file}: " } "{ticket.summary}" } } } }
                    }
                    if let Some(message) = failure() { p { class: "error", role: "alert", "Review failed: {message}" } }
                    button { r#type: "button", disabled: !value.enabled || value.running || busy(), onclick: action,
                        if busy() || value.running { "Review in progress…" } else { "Run verification review" }
                    }
                    button { r#type: "button", disabled: busy(), onclick: refresh,
                        if value.running { "Refresh review status" } else { "Refresh status" }
                    }
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Certificate, Outcome};

    #[test]
    fn deserializes_cli_validation_certificate_shape() {
        let certificate: Certificate = serde_json::from_str(
            r#"{"issued_by":"ReleaseQuorumJudge","approved":false,"unanimous_required":true,"evidence_complete":false,"reviewers_approved":1,"reviewers_total":1,"critical_count":1,"high_count":0,"workspace_fnv1a_digest":"abc123","verdicts":[{"reviewer":"SpecFidelityReviewer","approved":false,"llm_audited":false,"cross_model_isolated":false,"findings":[{"severity":"Critical","message":"missing guard","file":"src/lib.rs","remediation":"add the guard","route_to":"BuilderCore"}]}],"remediation_tickets":[{"owner":"BuilderCore","raised_by":"SpecFidelityReviewer","severity":"Critical","file":"src/lib.rs","summary":"missing guard -> add the guard"}]}"#,
        ).unwrap();
        assert!(!certificate.approved);
        assert!(!certificate.is_approved());
        assert_eq!(certificate.verdicts[0].findings[0].message, "missing guard");
        assert_eq!(certificate.remediation_tickets[0].severity, "Critical");
    }

    fn approved_certificate() -> Certificate {
        serde_json::from_str(
            r#"{"issued_by":"ReleaseQuorumJudge","approved":true,"unanimous_required":true,"evidence_complete":true,"reviewers_approved":9,"reviewers_total":9,"critical_count":0,"high_count":0,"workspace_fnv1a_digest":"abc123","verdicts":[],"remediation_tickets":[]}"#,
        )
        .unwrap()
    }

    #[test]
    fn incomplete_evidence_is_not_reported_as_ordinary_issues() {
        let mut incomplete = approved_certificate();
        incomplete.approved = false;
        incomplete.evidence_complete = false;
        assert_eq!(incomplete.outcome(), Outcome::IncompleteEvidence);
        // Even with findings present, missing evidence takes precedence.
        incomplete.critical_count = 2;
        assert_eq!(incomplete.outcome(), Outcome::IncompleteEvidence);

        let mut issues = approved_certificate();
        issues.approved = false;
        issues.high_count = 1;
        assert_eq!(issues.outcome(), Outcome::IssuesFound);
        assert_eq!(approved_certificate().outcome(), Outcome::Approved);
    }

    #[test]
    fn approval_requires_unanimous_complete_clean_certificate() {
        assert!(approved_certificate().is_approved());
        for mutate in [
            (|c: &mut Certificate| c.reviewers_approved = 8) as fn(&mut Certificate),
            |c| c.unanimous_required = false,
            |c| c.evidence_complete = false,
            |c| c.high_count = 1,
            |c| c.critical_count = 1,
            |c| c.approved = false,
        ] {
            let mut certificate = approved_certificate();
            mutate(&mut certificate);
            assert!(!certificate.is_approved());
        }
    }

    #[test]
    fn shared_certificate_fixtures_match_web_outcomes() {
        let approved: Certificate = serde_json::from_str(include_str!(
            "../../../../rust/parity/fixtures/verification-certificate/approved.json"
        ))
        .unwrap();
        assert_eq!(approved.outcome(), Outcome::Approved);
        assert!(approved.is_approved());

        let non_unanimous: Certificate = serde_json::from_str(include_str!(
            "../../../../rust/parity/fixtures/verification-certificate/non-unanimous.json"
        ))
        .unwrap();
        assert_eq!(non_unanimous.outcome(), Outcome::IssuesFound);
        assert!(!non_unanimous.is_approved());

        let incomplete: Certificate = serde_json::from_str(include_str!(
            "../../../../rust/parity/fixtures/verification-certificate/incomplete-evidence.json"
        ))
        .unwrap();
        assert_eq!(incomplete.outcome(), Outcome::IncompleteEvidence);
        assert!(!incomplete.is_approved());
    }
}
