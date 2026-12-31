use vstd::prelude::*;

include!("append.rs");

verus! {

pub open spec fn next_sequence(last: i32, candidate: i32, limit: i32) -> bool {
    workflow_next_sequence!(last, candidate, limit)
}

pub open spec fn contiguous_next(last: i32, candidate: i32) -> bool {
    last >= 0 && candidate as int == last as int + 1
}

pub fn accepts_next(last: i32, candidate: i32, limit: i32) -> (result: bool)
    ensures
        result == next_sequence(last, candidate, limit),
{
    workflow_next_sequence!(last, candidate, limit)
}

pub proof fn next_sequence_iff_contiguous_and_bounded(
    last: i32,
    candidate: i32,
    limit: i32,
)
    ensures
        next_sequence(last, candidate, limit)
            <==> (contiguous_next(last, candidate) && candidate <= limit),
{
}

pub proof fn first_sequence_is_one(limit: i32, candidate: i32)
    ensures
        next_sequence(0, candidate, limit) <==> (candidate == 1 && candidate <= limit),
{
}

pub proof fn accepted_sequence_has_no_duplicate(
    last: i32,
    candidate: i32,
    limit: i32,
)
    requires
        next_sequence(last, candidate, limit),
    ensures
        candidate > last,
        candidate as int == last as int + 1,
{
}

pub proof fn accepted_sequence_has_no_gap(
    last: i32,
    candidate: i32,
    limit: i32,
)
    requires
        next_sequence(last, candidate, limit),
    ensures
        candidate as int == last as int + 1,
{
}

pub proof fn duplicate_sequence_is_rejected(last: i32, limit: i32)
    ensures
        !next_sequence(last, last, limit),
{
}

pub proof fn maximum_sequence_fails_closed(limit: i32, candidate: i32)
    ensures
        !next_sequence(i32::MAX, candidate, limit),
{
}

pub proof fn accepted_candidate_is_unique(
    last: i32,
    first: i32,
    second: i32,
    limit: i32,
)
    requires
        next_sequence(last, first, limit),
        next_sequence(last, second, limit),
    ensures
        first == second,
{
}

}

fn main() {}
