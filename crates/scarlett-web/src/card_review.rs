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
}

impl<'a> Review<'a> {
    pub(super) fn of(card: &'a Card) -> Option<Self> {
        let metadata = &card.metadata;
        let number = metadata.open_pull_request_number?;
        let url = card
            .work_item
            .sources
            .iter()
            .find(|source| source.metadata.github_pull_request_number == Some(number))
            .and_then(|source| source.url.as_deref())
            .filter(|url| url.starts_with("https://"));
        let current = metadata.reviewed_pull_request_number == Some(number)
            && metadata.reviewed_head_sha.is_some()
            && metadata.reviewed_head_sha == metadata.pull_request_head_sha;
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
            if let Some(findings) = review.findings {
                h4 { "Review findings" }
                p { class: "description", "{findings}" }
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
                })
            );
        }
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
