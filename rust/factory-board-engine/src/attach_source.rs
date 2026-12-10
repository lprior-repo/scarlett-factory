//! `WorkItemsStorage.attachSource` (`storage/domains/work-items/base.js` and `cards.js`) and the
//! retry loop `#attachLinkedItem` runs around it (`dispatcher.js`). The storage's outcome is decided
//! by the source's owner and the card's revision; a unique violation on the sources table is
//! resolved by looking up the owner again. Reads and writes stay with the caller.

/// What `attachSource` does for one attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachStep {
    /// No board row for the card id (`cards.attachSource` returns null).
    Missing,
    /// The source is new to the project and the revision matched: the card's revision is bumped and
    /// the source row inserted.
    Attached,
    /// The source already belongs to this card: nothing is written, the card is returned.
    AlreadyAttached,
    /// Another card owns the source (`WorkItemSourceConflictError`, carries the owner id).
    OwnedBy(String),
    /// The card's revision moved under the write (`WorkItemUpdateConflictError`).
    RevisionConflict,
}

/// One attempt's decision: `card` is the card's id and row revision (`None` when the row is gone),
/// `owner` the work item that already holds the source key in the project.
pub fn attach_source_step(
    card: Option<(&str, i64)>,
    owner: Option<&str>,
    expected_revision: Option<i64>,
) -> AttachStep {
    let Some((card_id, revision)) = card else {
        return AttachStep::Missing;
    };
    match owner {
        Some(owner) if owner == card_id => AttachStep::AlreadyAttached,
        Some(owner) => AttachStep::OwnedBy(owner.to_owned()),
        None if expected_revision.is_some_and(|expected| expected != revision) => {
            AttachStep::RevisionConflict
        }
        None => AttachStep::Attached,
    }
}

/// The `UniqueViolationError` branch of `attachSource`: a concurrent writer took the source key
/// first. The card is returned when it owns the source, else the owner (or `unknown`) is the conflict.
pub fn attach_source_unique_violation(card_id: Option<&str>, owner: Option<&str>) -> AttachStep {
    match (card_id, owner) {
        (Some(card), Some(owner)) if card == owner => AttachStep::AlreadyAttached,
        (_, Some(owner)) => AttachStep::OwnedBy(owner.to_owned()),
        (_, None) => AttachStep::OwnedBy("unknown".to_owned()),
    }
}

/// What the dispatcher's `#attachLinkedItem` attempt loop does with a step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachAttempt {
    /// The card now carries the source (`attached`, or already did).
    Accepted,
    /// The card can't take the source: the caller files the record as usual.
    Refused,
    /// The card's revision moved: read it again and attempt once more, up to three attempts.
    Retry,
}

/// `#attachLinkedItem`'s handling of a step: a missing row, a source owned elsewhere, or no result
/// all refuse; a revision conflict retries; both success steps accept.
pub fn attach_attempt(step: &AttachStep) -> AttachAttempt {
    match step {
        AttachStep::Attached | AttachStep::AlreadyAttached => AttachAttempt::Accepted,
        AttachStep::Missing | AttachStep::OwnedBy(_) => AttachAttempt::Refused,
        AttachStep::RevisionConflict => AttachAttempt::Retry,
    }
}

/// Runs the dispatcher's three-attempt loop over `steps` (one per attempt, in order): the first
/// accepted attempt wins; a refusal or three revision conflicts give up with false.
pub fn attach_loop(steps: &[AttachStep]) -> bool {
    for step in steps.iter().take(3) {
        match attach_attempt(step) {
            AttachAttempt::Accepted => return true,
            AttachAttempt::Refused => return false,
            AttachAttempt::Retry => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owner_other_than_card_is_a_conflict_before_revision() {
        let step = attach_source_step(Some(("card-a", 2)), Some("card-b"), Some(1));
        assert_eq!(step, AttachStep::OwnedBy("card-b".to_owned()));
    }

    #[test]
    fn owner_that_is_the_card_is_already_attached() {
        let step = attach_source_step(Some(("card-a", 2)), Some("card-a"), Some(1));
        assert_eq!(step, AttachStep::AlreadyAttached);
        assert!(attach_loop(&[step]));
    }

    #[test]
    fn stale_revision_retries_then_gives_up_after_three() {
        let stale = attach_source_step(Some(("card-a", 3)), None, Some(2));
        assert_eq!(stale, AttachStep::RevisionConflict);
        assert!(!attach_loop(&[stale.clone(), stale.clone(), stale.clone()]));
        assert!(attach_loop(&[stale.clone(), AttachStep::Attached]));
    }

    #[test]
    fn revision_conflicts_never_exceed_three_attempts() {
        let stale = AttachStep::RevisionConflict;
        assert!(!attach_loop(&[
            stale.clone(),
            stale.clone(),
            stale.clone(),
            AttachStep::Attached
        ]));
    }

    #[test]
    fn missing_row_refuses_without_retry() {
        let missing = attach_source_step(None, None, None);
        assert_eq!(missing, AttachStep::Missing);
        assert!(!attach_loop(&[missing, AttachStep::Attached]));
    }

    #[test]
    fn unique_violation_on_own_card_counts_as_attached() {
        let step = attach_source_unique_violation(Some("card-a"), Some("card-a"));
        assert_eq!(attach_attempt(&step), AttachAttempt::Accepted);
    }

    #[test]
    fn unique_violation_without_owner_is_unknown_conflict() {
        let step = attach_source_unique_violation(Some("card-a"), None);
        assert_eq!(step, AttachStep::OwnedBy("unknown".to_owned()));
        assert!(!attach_loop(&[step]));
    }
}
