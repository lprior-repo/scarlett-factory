//! Generation-rollover decision and buffered-activation text, from `@mastra/memory`'s observational
//! memory (`src-CHDmfrJu.js:36652` `isReflectionApplied`, `:36659` `bufferedActivationText`).
//!
//! A reflection write returns the record the storage adapter now holds. The reflection was applied to
//! that record if it is the new record, or, for an adapter that predates `newRecordId` (and so never sets
//! `supersededBy`), if it is some record other than the one reflected.

use crate::js;

/// The `supersededBy` field of a returned record. The original distinguishes an absent field
/// (`undefined`) from an explicit `null` and from a record id, and only absence means a legacy adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Supersession<'a> {
    Undefined,
    Null,
    Id(&'a str),
}

/// A record returned by a reflection write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReturnedRecord<'a> {
    pub id: &'a str,
    pub superseded_by: Supersession<'a>,
}

/// `isReflectionApplied(returned, newRecordId, reflectedRecordId)`.
pub fn is_reflection_applied(
    returned: ReturnedRecord<'_>,
    new_record_id: &str,
    reflected_record_id: &str,
) -> bool {
    if returned.id == new_record_id {
        return true;
    }
    returned.superseded_by == Supersession::Undefined && returned.id != reflected_record_id
}

/// `bufferedActivationText`: the buffered reflection replaces the first `reflected_line_count` lines, and
/// the trimmed remainder follows after a blank line.
pub fn buffered_activation_text(
    buffered_reflection: &str,
    observations: &str,
    reflected_line_count: usize,
) -> String {
    let unreflected = observations
        .split('\n')
        .skip(reflected_line_count)
        .collect::<Vec<_>>()
        .join("\n");
    let unreflected = js::trim(&unreflected);
    if unreflected.is_empty() {
        buffered_reflection.to_owned()
    } else {
        format!("{buffered_reflection}\n\n{unreflected}")
    }
}
