//! `integrations/github/stale-reviews.js`: `selectStaleFactoryReviews`, `isFactoryApproveVerdict`,
//! and `isFactoryRequestChangesVerdict` — the Factory change requests an approval has superseded.
//!
//! GitHub keeps a reviewer's change request blocking until that same reviewer approves or it is
//! dismissed, so one left by Factory's app identity pins `reviewDecision` at
//! CHANGES_REQUESTED after a separate reviewer identity approves. A review is selected only when
//! it is its author's latest verdict (comments do not replace a verdict on GitHub), was submitted
//! before the approval, is a change request carrying Factory's verdict marker, and its author is
//! verified as Factory. Nothing is selected unless the approval is still in effect.
//!
//! The verdict line is read with the shared `normalizedVerdictLine` port
//! (`factory_github::verdict::normalized_verdict_line`). `dismissStaleFactoryReviews`, the
//! list-and-dismiss I/O over the version control, is not ported: this slice performs no GitHub
//! API writes.

use factory_github::verdict::{normalized_verdict_line, requests_changes_verdict};
use indexmap::IndexMap;

fn approval_verdict(line: &str) -> bool {
    let Some(verdict) = line.strip_prefix("verdict:") else {
        return false;
    };
    matches!(
        verdict.strip_prefix(' ').unwrap_or(verdict),
        "approve" | "approved"
    )
}

/// `isFactoryApproveVerdict`: whether the body's verdict line is `Verdict: approve`
/// (or `Verdict: approved`). A body the normalization reads as nothing fails, as the JS tests
/// the normalized line or `""`.
pub fn is_factory_approve_verdict(body: Option<&str>) -> bool {
    normalized_verdict_line(body)
        .as_deref()
        .is_some_and(approval_verdict)
}

/// `isFactoryRequestChangesVerdict`: whether the body's verdict line is
/// `Verdict: request changes` (or `Verdict: changes requested`).
pub fn is_factory_request_changes_verdict(body: Option<&str>) -> bool {
    requests_changes_verdict(body)
}

/// The states GitHub reports for a review (`ReviewState`). The JS compares states by literal,
/// so any state the union does not name reads as `Other` and never matches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewState {
    Pending,
    Commented,
    Approved,
    ChangesRequested,
    Dismissed,
    Other,
}

impl ReviewState {
    /// The JS literal of each state; anything else reads as `Other`.
    pub fn from_state(state: &str) -> Self {
        match state {
            "pending" => Self::Pending,
            "commented" => Self::Commented,
            "approved" => Self::Approved,
            "changes-requested" => Self::ChangesRequested,
            "dismissed" => Self::Dismissed,
            _ => Self::Other,
        }
    }
}

/// A pull request review the selection reads. The JS `Review` also carries `url` and `commitId`;
/// the selection never reads them.
#[derive(Debug)]
pub struct Review {
    pub id: String,
    /// A falsy author (absent or empty) is skipped by the latest-verdict build.
    pub author: Option<String>,
    pub body: Option<String>,
    pub state: ReviewState,
    /// The submission time, compared as the JS compares it: a string, ordered lexicographically.
    pub submitted_at: Option<String>,
}

/// The approval the decision points at (`approving`): the review id and the author the decision
/// believes approved.
#[derive(Debug)]
pub struct Approving {
    pub review_id: String,
    pub author: String,
}

/// The submission time the latest-verdict build compares, with the JS `?? ""` fallback for an
/// absent time.
fn submitted_or_empty(review: &Review) -> &str {
    review.submitted_at.as_deref().unwrap_or_default()
}

/// The latest verdict per case-folded author, with the author keys in first-appearance order.
///
/// This mirrors the JS `latestByAuthor` map: a review with a falsy author, or a `pending` or
/// `commented` state, is skipped. Among the rest, a review replaces the stored one for its key
/// only when its submission time is greater than or equal to the stored one's (an absent time
/// reads as `""`), and replacing an existing key keeps the key's first-appearance position.
fn latest_verdicts(reviews: &[Review]) -> IndexMap<String, &Review> {
    let mut latest = IndexMap::new();
    for review in reviews {
        let Some(author) = review.author.as_deref().filter(|author| !author.is_empty()) else {
            continue;
        };
        if matches!(review.state, ReviewState::Pending | ReviewState::Commented) {
            continue;
        }
        let key = author.to_lowercase();
        let previous = latest.entry(key).or_insert(review);
        if !submitted_or_empty(review)
            .encode_utf16()
            .lt(submitted_or_empty(previous).encode_utf16())
        {
            *previous = review;
        }
    }
    latest
}

/// The JS filter for one candidate of the latest verdicts: it is not the approval itself, not
/// the approving author's review, it is a change request submitted before the cutoff (and with a
/// present time), it carries Factory's change-request verdict marker, and its author is verified
/// as Factory. The author reaches `is_factory_author` as stored, un-case-folded.
fn supersedes_approval(
    review: &Review,
    author_key: &str,
    approving: &Approving,
    approving_author: &str,
    cutoff: &str,
    is_factory_author: &dyn Fn(&str) -> bool,
) -> bool {
    if review.id == approving.review_id || author_key == approving_author {
        return false;
    }
    if review.state != ReviewState::ChangesRequested {
        return false;
    }
    let Some(submitted) = review.submitted_at.as_deref() else {
        return false;
    };
    if submitted.is_empty() || !submitted.encode_utf16().lt(cutoff.encode_utf16()) {
        return false;
    }
    if !is_factory_request_changes_verdict(review.body.as_deref()) {
        return false;
    }
    match review.author.as_deref() {
        Some(author) => is_factory_author(author),
        None => false,
    }
}

/// `selectStaleFactoryReviews`: the Factory change requests the approval has superseded, in the
/// order the author keys first appear. Empty unless the approval is still in effect: it must
/// exist, be `approved`, carry a non-empty submission time, and still be its author's latest
pub fn select_stale_factory_reviews<'a>(
    reviews: &'a [Review],
    approving: &Approving,
    is_factory_author: &dyn Fn(&str) -> bool,
) -> Vec<&'a Review> {
    let Some(approval) = reviews
        .iter()
        .find(|review| review.id == approving.review_id)
    else {
        return Vec::new();
    };
    if approval.state != ReviewState::Approved {
        return Vec::new();
    }
    let Some(cutoff) = approval
        .submitted_at
        .as_deref()
        .filter(|submitted| !submitted.is_empty())
    else {
        return Vec::new();
    };
    let latest = latest_verdicts(reviews);
    let approving_author = approving.author.to_lowercase();
    let Some(approving_latest) = latest.get(&approving_author) else {
        return Vec::new();
    };
    if approving_latest.id != approval.id {
        return Vec::new();
    }
    latest
        .into_iter()
        .filter_map(|(author_key, review)| {
            supersedes_approval(
                review,
                &author_key,
                approving,
                &approving_author,
                cutoff,
                is_factory_author,
            )
            .then_some(review)
        })
        .collect()
}
