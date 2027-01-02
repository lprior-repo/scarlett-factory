use dioxus::prelude::*;
use serde::Deserialize;

use crate::{api, api::ApiError};
#[path = "change_evidence.rs"]
mod change_evidence;
use scarlett_core::contracts::verification_certificate::Certificate;
pub(crate) use scarlett_core::contracts::verification_certificate::Outcome;

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct State {
    enabled: bool,
    running: bool,
    certificate: Option<Certificate>,
    error: Option<String>,
}

async fn load(project_id: &str) -> Result<State, ApiError> {
    api::get_project("/web/verification", project_id).await
}

pub(crate) async fn summary(
    project_id: &str,
) -> Result<
    (
        bool,
        bool,
        Option<(Outcome, usize, usize, usize, usize)>,
        Option<String>,
    ),
    ApiError,
> {
    load(project_id).await.map(|state| {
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

async fn review(project_id: &str) -> Result<State, ApiError> {
    api::post_project(
        "/web/verification/review",
        project_id,
        &serde_json::json!({}),
    )
    .await
}

#[component]
pub(super) fn Verification(project_id: String) -> Element {
    let mut state = use_resource({
        let project_id = project_id.clone();
        move || {
            let project_id = project_id.clone();
            async move { load(&project_id).await }
        }
    });
    let mut busy = use_signal(|| false);
    let mut failure = use_signal(|| None::<String>);
    let evidence_project = project_id.clone();
    let action = move |_| {
        let project_id = project_id.clone();
        async move {
            if busy() {
                return;
            }
            busy.set(true);
            failure.set(None);
            match review(&project_id).await {
                Ok(_) => state.restart(),
                Err(error) => {
                    failure.set(Some(error.to_string()));
                    state.restart();
                }
            }
            busy.set(false);
        }
    };
    let refresh = move |_| state.restart();
    rsx! {
        section { class: "settings-group", "aria-labelledby": "settings-verification",
            h1 { id: "settings-verification", "Factory verification" }
            change_evidence::ChangeEvidence { key: "{evidence_project}", project_id: evidence_project.clone() }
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
                        { let ai_reviews = cert.ai_review_count(); rsx! {
                        h2 { "{cert.outcome().heading()}" }
                        if !cert.evidence_complete { p { class: "error", role: "alert", "Reviewer evidence is incomplete: the panel could not be fully assessed, so this certificate cannot approve the workspace." } }
                        p { "{cert.reviewers_approved} of {cert.reviewers_total} reviewers approved; {cert.critical_count} critical and {cert.high_count} high findings." }
                        if ai_reviews == 0 {
                            p { "Automated source checks only; no completed AI review was recorded." }
                        } else {
                            p { "AI source reviews: {ai_reviews} of {cert.reviewers_total} reviewers." }
                        }
                        p { "Issued by {cert.issued_by}. Workspace digest: {cert.workspace_fnv1a_digest}" }
                        h3 { "Reviewer findings" }
                        ul { for verdict in &cert.verdicts { li {
                            strong { "{verdict.reviewer}: " } if verdict.approved { "approved" } else { "needs work" }
                            for finding in &verdict.findings { p { strong { "{finding.severity} · {finding.file}: " } "{finding.message} Remediation: {finding.remediation}" } }
                        } } }
                        if !cert.remediation_tickets.is_empty() { h3 { "Remediation items" } ul { for ticket in &cert.remediation_tickets { li { strong { "{ticket.severity} · {ticket.file}: " } "{ticket.summary}" } } } }
                        } }
                    }
                    if let Some(message) = failure() { p { class: "error", role: "alert", "Review failed: {message}" } }
                    crate::ui::Actions {
                        crate::ui::Button { primary: true, disabled: !value.enabled || value.running || busy(), onclick: action,
                            if busy() || value.running { "Review in progress…" } else { "Run verification review" }
                        }
                        crate::ui::Button { icon: crate::ui::Icon::Refresh, disabled: busy(), onclick: refresh,
                            if value.running { "Refresh review status" } else { "Refresh status" }
                        }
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
        assert_eq!(certificate.ai_review_count(), 0);
        let mut audited = certificate.clone();
        audited.verdicts[0].llm_audited = true;
        assert_eq!(audited.ai_review_count(), 1);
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
}
