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

pub fn is_factory_approve_verdict(body: Option<&str>) -> bool {
    normalized_verdict_line(body)
        .as_deref()
        .is_some_and(approval_verdict)
}

pub fn is_factory_request_changes_verdict(body: Option<&str>) -> bool {
    requests_changes_verdict(body)
}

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

#[derive(Debug)]
pub struct Review {
    pub id: String,
    pub author: Option<String>,
    pub body: Option<String>,
    pub state: ReviewState,
    pub submitted_at: Option<String>,
}

#[derive(Debug)]
pub struct Approving {
    pub review_id: String,
    pub author: String,
}

fn submitted_or_empty(review: &Review) -> &str {
    review.submitted_at.as_deref().unwrap_or_default()
}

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
