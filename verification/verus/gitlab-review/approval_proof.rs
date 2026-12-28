// Verus proof for the GitLab group review approval predicate.
//
// `approval.rs` is `include!`d here and in
// `crates/scarlett-server/src/gitlab_group_review/notes.rs`, so the expression
// these lemmas reason about is the expression the server evaluates. The claim
// proven below is the one the review note makes: a note is "approved" if and
// only if the reviewed diff produced zero candidate defects and zero binary
// changes. There is no `assume` and no `admit`: every step is closed by the
// definition of the shared macro.
use vstd::prelude::*;

include!("approval.rs");

verus! {

/// The rendering decision, as a spec function over the shared macro.
pub open spec fn approved(findings: usize, binaries: usize) -> bool {
    review_approved!(findings, binaries)
}

/// The label the note header carries for that decision.
pub open spec fn kind(findings: usize, binaries: usize) -> &'static str {
    if approved(findings, binaries) {
        "approved"
    } else {
        "changes requested"
    }
}

/// Runtime counterpart: the value `notes::body` computes. Its postcondition ties
/// the compiled code to [`approved`], so the lemmas below are about the running
/// service and not a model of it.
pub fn decide(findings: usize, binaries: usize) -> (result: bool)
    ensures
        result == approved(findings, binaries),
{
    review_approved!(findings, binaries)
}

/// The central equivalence: approval is exactly "no findings and no binaries".
pub proof fn approved_iff_clean(findings: usize, binaries: usize)
    ensures
        approved(findings, binaries) <==> (findings == 0 && binaries == 0),
{
}

/// Any surviving candidate defect blocks approval, so a note can never both
/// suppress a finding for length and still claim approval.
pub proof fn finding_blocks_approval(findings: usize, binaries: usize)
    requires
        findings > 0,
    ensures
        !approved(findings, binaries),
{
}

/// Any binary change blocks approval: uninspected contents always need a human.
pub proof fn binary_blocks_approval(findings: usize, binaries: usize)
    requires
        binaries > 0,
    ensures
        !approved(findings, binaries),
{
}

/// An approved note reports no outstanding work.
pub proof fn approved_means_clean(findings: usize, binaries: usize)
    requires
        approved(findings, binaries),
    ensures
        findings == 0,
        binaries == 0,
{
}

/// The header label is "approved" exactly when nothing is outstanding, which is
/// also the only case in which the "no concrete regressions" trailer is written.
pub proof fn approved_label_iff_clean(findings: usize, binaries: usize)
    ensures
        (kind(findings, binaries) == "approved") <==> (findings == 0 && binaries == 0),
{
}

/// Consistency of the decision and its rendered label on every input.
pub proof fn label_matches_decision(findings: usize, binaries: usize)
    ensures
        approved(findings, binaries) <==> kind(findings, binaries) == "approved",
{
}

} // verus!

fn main() {}
