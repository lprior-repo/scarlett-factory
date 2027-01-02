use crate::api::Card;
use dioxus::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Verdict {
    Waiting,
    Approved,
    ChangesRequested,
}

impl Verdict {
    fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Awaiting review",
            Self::Approved => "Approved",
            Self::ChangesRequested => "Changes requested",
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Approved => "approved",
            Self::ChangesRequested => "changes",
        }
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct Review<'a> {
    pub(super) number: u64,
    url: Option<&'a str>,
    pub(super) verdict: Verdict,
    findings: Option<&'a str>,
    rubric: Option<&'a scarlett_core::review_rubric::ReviewRubric>,
}

impl<'a> Review<'a> {
    pub(super) fn of(card: &'a Card) -> Option<Self> {
        let metadata = &card.metadata;
        let number = metadata.open_pull_request_number?;
        let url = card
            .work_item
            .sources
            .iter()
            .find(|source| {
                source.metadata.github_pull_request_number == Some(number)
                    || source.metadata.gitlab_merge_request_iid == Some(number)
            })
            .and_then(|source| source.url.as_deref())
            .filter(|url| url.starts_with("https://"));
        let heads_match = match (&metadata.reviewed_head_sha, &metadata.pull_request_head_sha) {
            (Some(reviewed), Some(head)) => reviewed.eq_ignore_ascii_case(head),
            (Some(_), None) => true,
            _ => false,
        };
        let current = metadata.reviewed_pull_request_number == Some(number) && heads_match;
        let verdict = match metadata.review_verdict.as_deref() {
            Some("approve") if current => Verdict::Approved,
            Some("request changes") if current => Verdict::ChangesRequested,
            _ => Verdict::Waiting,
        };
        let findings = metadata
            .review_findings
            .as_deref()
            .filter(|text| verdict != Verdict::Waiting && !text.is_empty());
        Some(Self {
            number,
            url,
            verdict,
            findings,
            rubric: metadata
                .review_rubric
                .as_ref()
                .filter(|_| verdict != Verdict::Waiting),
        })
    }
}

#[component]
pub(super) fn ReviewBadge(verdict: Verdict, number: Option<u64>) -> Element {
    rsx! {
        span { class: "review-badge", "data-verdict": verdict.key(),
            if let Some(number) = number { "#{number} · " }
            {verdict.label()}
        }
    }
}

#[component]
pub(super) fn CardReview(card: ReadSignal<Card>) -> Element {
    let card = card.read();
    let Some(review) = Review::of(&card) else {
        return rsx! {};
    };
    rsx! {
        section { class: "card-review", "data-testid": "card-review", "aria-label": "Pull request",
            h3 { "Pull request" }
            p { class: "card-review-status",
                if let Some(url) = review.url {
                    a { href: "{url}", target: "_blank", rel: "noreferrer", "#{review.number}" }
                } else {
                    span { "#{review.number}" }
                }
                ReviewBadge { verdict: review.verdict }
            }
            if let Some(reason) = &card.metadata.review_comment_failure {
                p { class: "description", role: "status", "{reason}" }
            }
            if let Some(findings) = review.findings {
                h4 { "Review findings" }
                p { class: "description", "{findings}" }
            }
            if let Some(rubric) = review.rubric {
                h4 { "Review questions" }
                dl {
                    for (question, answer) in rubric.answers() {
                        div { key: "{question}",
                            dt { "{question}" }
                            dd {
                                if answer.yes { "Yes: " } else { "No: " }
                                "{answer.reason()}"
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn card(metadata: Value, url: &str) -> Result<Card, serde_json::Error> {
        serde_json::from_value(json!({
            "id":"card","title":"Card","stages":["pr-review"],"revision":1,"metadata":metadata,
            "workItem":{"sources":[
                {"url":"https://github.com/o/r/pull/7","metadata":{"githubPullRequestNumber":7}},
                {"url":url,"metadata":{"githubPullRequestNumber":8}}
            ]}
        }))
    }

    #[test]
    fn a_verdict_counts_only_for_the_open_pull_request_and_its_head()
    -> Result<(), serde_json::Error> {
        const URL: &str = "https://github.com/o/r/pull/8";
        for (verdict, reviewed, sha, expected) in [
            ("approve", 8, "b", Verdict::Approved),
            ("request changes", 8, "b", Verdict::ChangesRequested),
            ("request changes", 7, "a", Verdict::Waiting),
            ("approve", 8, "a", Verdict::Waiting),
        ] {
            let card = card(
                json!({"openPullRequestNumber":8,"pullRequestHeadSha":"b","reviewVerdict":verdict,
                    "reviewedPullRequestNumber":reviewed,"reviewedHeadSha":sha,"reviewFindings":"why"}),
                URL,
            )?;
            assert_eq!(
                Review::of(&card),
                Some(Review {
                    number: 8,
                    url: Some(URL),
                    verdict: expected,
                    findings: (expected != Verdict::Waiting).then_some("why"),
                    rubric: None,
                })
            );
        }
        Ok(())
    }

    #[test]
    fn a_verdict_counts_when_the_recorded_head_matches_ignoring_case()
    -> Result<(), serde_json::Error> {
        const URL: &str = "https://github.com/o/r/pull/8";
        let card = card(
            json!({"openPullRequestNumber":8,"pullRequestHeadSha":"ABC123","reviewVerdict":"approve",
                "reviewedPullRequestNumber":8,"reviewedHeadSha":"abc123","reviewFindings":"why"}),
            URL,
        )?;
        let review = Review::of(&card).expect("review present");
        assert_eq!(review.verdict, Verdict::Approved);
        Ok(())
    }

    #[test]
    fn a_verdict_survives_a_new_working_pull_request_with_no_recorded_head()
    -> Result<(), serde_json::Error> {
        const URL: &str = "https://github.com/o/r/pull/8";
        let card = card(
            json!({"openPullRequestNumber":8,"reviewVerdict":"request changes",
                "reviewedPullRequestNumber":8,"reviewedHeadSha":"abc123","reviewFindings":"why"}),
            URL,
        )?;
        let review = Review::of(&card).expect("review present");
        assert_eq!(review.verdict, Verdict::ChangesRequested);
        assert_eq!(review.findings, Some("why"));
        Ok(())
    }

    #[test]
    fn a_verdict_counts_only_for_the_pull_request_it_reviewed() -> Result<(), serde_json::Error> {
        const URL: &str = "https://github.com/o/r/pull/8";
        let card = card(
            json!({"openPullRequestNumber":8,"reviewVerdict":"approve",
                "reviewedPullRequestNumber":7,"reviewedHeadSha":"abc123","reviewFindings":"why"}),
            URL,
        )?;
        assert_eq!(
            Review::of(&card).map(|review| review.verdict),
            Some(Verdict::Waiting)
        );
        Ok(())
    }

    #[test]
    fn a_gitlab_merge_request_link_still_shows() -> Result<(), serde_json::Error> {
        let card = serde_json::from_value(json!({
            "id":"card","title":"Card","stages":["pr-review"],"revision":1,
            "metadata":{"openPullRequestNumber":21},
            "workItem":{"sources":[
                {"url":"https://gitlab.com/o/r/-/merge_requests/21","metadata":{"gitlabMergeRequestIid":21}}
            ]}
        }))?;
        let review = Review::of(&card).expect("review present");
        assert_eq!(review.number, 21);
        assert_eq!(
            review.url,
            Some("https://gitlab.com/o/r/-/merge_requests/21")
        );
        Ok(())
    }

    #[test]
    fn a_card_without_a_usable_pull_request_shows_no_link() -> Result<(), serde_json::Error> {
        assert_eq!(Review::of(&card(Value::Null, "")?), None);
        let unsafe_link = card(json!({"openPullRequestNumber":8}), "javascript:alert(1)")?;
        let review = Review::of(&unsafe_link).map(|review| (review.url, review.verdict));
        assert_eq!(review, Some((None, Verdict::Waiting)));
        Ok(())
    }
}
