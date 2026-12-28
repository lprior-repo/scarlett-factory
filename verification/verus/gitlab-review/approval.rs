// The single approval predicate for the GitLab group review lane.
//
// `notes::body` renders "approved" exactly when the reviewed diff produced no
// candidate defects and no binary changes. That predicate lives here, once, and
// is shared by the server (`include!` in `gitlab_group_review/notes.rs`) and the
// Verus proof (`approval_proof.rs`). It is written in the intersection of the two
// languages: one small expression macro, one pure boolean expression, so the
// proof talks about the expression the service actually evaluates — no copy of
// the logic to drift, and no `assume` to bridge the gap.

// Approved iff the note renders no candidate defect and no binary change.
macro_rules! review_approved {
    ($findings:expr, $binaries:expr) => {
        $findings == 0 && $binaries == 0
    };
}
