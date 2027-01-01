use vstd::prelude::*;

verus! {

pub struct TurnState {
    pub fired: Set<(int, nat)>,
    pub active: Set<(int, nat)>,
    pub used: Map<int, nat>,
    pub budget: Map<int, nat>,
}

pub open spec fn state_well_formed(s: TurnState) -> bool {
    forall |n: int, g: nat|
        #[trigger] s.active.contains((n, g))
            ==> s.used.contains_key(n)
                && s.budget.contains_key(n)
                && s.used[n] < s.budget[n]
                && !s.fired.contains((n, g))
}

pub open spec fn growth_is_eligible(s: TurnState, additions: Set<(int, nat)>) -> bool {
    forall |n: int, g: nat|
        #[trigger] additions.contains((n, g))
            ==> s.used.contains_key(n)
                && s.budget.contains_key(n)
                && s.used[n] < s.budget[n]
                && !s.fired.contains((n, g))
}

pub open spec fn grown(s: TurnState, additions: Set<(int, nat)>) -> TurnState {
    TurnState {
        fired: s.fired,
        active: s.active.union(additions),
        used: s.used,
        budget: s.budget,
    }
}

pub open spec fn withdrawn(s: TurnState, n: int, g: nat) -> TurnState {
    TurnState {
        fired: s.fired,
        active: s.active.remove((n, g)),
        used: s.used,
        budget: s.budget,
    }
}

pub open spec fn fireable(s: TurnState, n: int, g: nat) -> bool {
    s.active.contains((n, g))
        && !s.fired.contains((n, g))
        && s.used.contains_key(n)
        && s.budget.contains_key(n)
        && s.used[n] < s.budget[n]
}

pub open spec fn fired_state(s: TurnState, n: int, g: nat) -> TurnState {
    TurnState {
        fired: s.fired.insert((n, g)),
        active: s.active.filter(|pair: (int, nat)|
            pair != (n, g) && (pair.0 != n || s.used[n] + 1 < s.budget[n])),
        used: s.used.insert(n, s.used[n] + 1),
        budget: s.budget,
    }
}

pub open spec fn turn_invariant(s: TurnState) -> bool {
    state_well_formed(s)
        && s.used.dom() == s.budget.dom()
        && forall |n: int| #[trigger] s.used.contains_key(n)
            ==> s.used[n] <= s.budget[n]
}

pub open spec fn initial_turn(budget: Map<int, nat>) -> TurnState {
    TurnState {
        fired: Set::empty(),
        active: Set::empty(),
        used: Map::new(|n: int| budget.contains_key(n), |n: int| 0nat),
        budget,
    }
}

pub proof fn initial_turn_is_well_formed(budget: Map<int, nat>)
    ensures turn_invariant(initial_turn(budget)),
{
    assert(initial_turn(budget).used.dom() =~= budget.dom());
}

pub proof fn growth_preserves_turn_invariant(s: TurnState, additions: Set<(int, nat)>)
    requires turn_invariant(s), growth_is_eligible(s, additions),
    ensures turn_invariant(grown(s, additions)),
{
    growth_keeps_new_active_set_within_budget(s, additions);
}

pub proof fn withdrawal_preserves_turn_invariant(s: TurnState, n: int, g: nat)
    requires turn_invariant(s),
    ensures turn_invariant(withdrawn(s, n, g)),
{
}

pub proof fn firing_preserves_turn_invariant(s: TurnState, n: int, g: nat)
    requires turn_invariant(s), fireable(s, n, g),
    ensures turn_invariant(fired_state(s, n, g)),
{
    let next = fired_state(s, n, g);
    assert(next.used.dom() =~= next.budget.dom());
    assert forall |m: int| #[trigger] next.used.contains_key(m)
        implies next.used[m] <= next.budget[m] by {
        if m == n {
            assert(s.used[n] + 1 <= s.budget[n]);
        } else {
            assert(s.used.contains_key(m));
        }
    }
    assert forall |m: int, h: nat| #[trigger] next.active.contains((m, h))
        implies next.used.contains_key(m)
            && next.budget.contains_key(m)
            && next.used[m] < next.budget[m]
            && !next.fired.contains((m, h)) by {
        assert(s.active.contains((m, h)));
        assert((m, h) != (n, g));
        if m == n {
            assert(s.used[n] + 1 < s.budget[n]);
        }
    }
}

pub proof fn firing_retains_other_eligible_generations(
    s: TurnState,
    n: int,
    g: nat,
    other: nat,
)
    requires
        fireable(s, n, g),
        s.active.contains((n, other)),
        other != g,
        s.used[n] + 1 < s.budget[n],
    ensures
        fired_state(s, n, g).active.contains((n, other)),
{
}

pub proof fn exhausted_budget_with_multiple_generations_is_reachable()
    ensures
        exists |s: TurnState| #[trigger] turn_invariant(s)
            && s.active.contains((0int, 0nat))
            && s.active.contains((0int, 1nat))
            && fireable(s, 0, 0)
            && turn_invariant(fired_state(s, 0, 0))
            && fired_state(s, 0, 0).used[0] == 1
            && fired_state(s, 0, 0).budget[0] == 1
            && !fired_state(s, 0, 0).active.contains((0int, 1nat)),
{
    let budget = Map::empty().insert(0int, 1nat);
    let initial = initial_turn(budget);
    let additions = Set::empty().insert((0int, 0nat)).insert((0int, 1nat));
    let ready = grown(initial, additions);
    initial_turn_is_well_formed(budget);
    assert(growth_is_eligible(initial, additions));
    growth_preserves_turn_invariant(initial, additions);
    assert(fireable(ready, 0, 0));
    firing_preserves_turn_invariant(ready, 0, 0);
    assert(ready.active.contains((0int, 0nat)));
    assert(ready.active.contains((0int, 1nat)));
    assert(fired_state(ready, 0, 0).used[0] == 1);
    assert(fired_state(ready, 0, 0).budget[0] == 1);
    assert(!fired_state(ready, 0, 0).active.contains((0int, 1nat)));
}

pub proof fn growth_preserves_history(
    s: TurnState,
    additions: Set<(int, nat)>,
    n: int,
    g: nat,
)
    requires
        s.fired.contains((n, g)),
    ensures
        grown(s, additions).fired.contains((n, g)),
{
    assert(grown(s, additions).fired =~= s.fired);
}

pub proof fn withdrawal_preserves_history(
    s: TurnState,
    n: int,
    g: nat,
    old_n: int,
    old_g: nat,
)
    requires
        s.fired.contains((old_n, old_g)),
    ensures
        withdrawn(s, n, g).fired.contains((old_n, old_g)),
{
    assert(withdrawn(s, n, g).fired =~= s.fired);
}

pub proof fn fire_is_single_use(
    s: TurnState,
    n: int,
    g: nat,
)
    requires
        fireable(s, n, g),
    ensures
        !s.fired.contains((n, g)),
        fired_state(s, n, g).fired.contains((n, g)),
{
    assert(!s.fired.contains((n, g)));
    assert(fired_state(s, n, g).fired.contains((n, g)));
}

pub proof fn firing_does_not_duplicate_prior_generation(
    s: TurnState,
    n: int,
    g: nat,
    prior: nat,
)
    requires
        fireable(s, n, g),
        s.fired.contains((n, prior)),
    ensures
        fired_state(s, n, g).fired.contains((n, prior)),
{
    assert(fired_state(s, n, g).fired =~= s.fired.insert((n, g)));
    assert(fired_state(s, n, g).fired.contains((n, prior)));
}

pub proof fn firing_respects_node_budget(
    s: TurnState,
    n: int,
    g: nat,
)
    requires
        fireable(s, n, g),
    ensures
        fired_state(s, n, g).used[n] <= fired_state(s, n, g).budget[n],
        fired_state(s, n, g).active.contains((n, g)) == false,
{
    assert(s.used[n] < s.budget[n]);
    assert(s.used[n] + 1 <= s.budget[n]);
    assert(fired_state(s, n, g).used[n] == s.used[n] + 1);
    assert(fired_state(s, n, g).budget[n] == s.budget[n]);
    assert(!fired_state(s, n, g).active.contains((n, g)));
}

pub proof fn union_membership(
    left: Set<(int, nat)>,
    right: Set<(int, nat)>,
    n: int,
    g: nat,
)
    requires
        left.union(right).contains((n, g)),
    ensures
        left.contains((n, g)) || right.contains((n, g)),
{
}

pub proof fn addition_is_eligible(
    s: TurnState,
    additions: Set<(int, nat)>,
    n: int,
    g: nat,
)
    requires
        growth_is_eligible(s, additions),
        additions.contains((n, g)),
    ensures
        s.used.contains_key(n),
        s.budget.contains_key(n),
        s.used[n] < s.budget[n],
        !s.fired.contains((n, g)),
{
}

pub proof fn growth_keeps_new_active_set_within_budget(
    s: TurnState,
    additions: Set<(int, nat)>,
)
    requires
        state_well_formed(s),
        growth_is_eligible(s, additions),
    ensures
        forall |n: int, g: nat|
            #[trigger] grown(s, additions).active.contains((n, g))
                ==> grown(s, additions).used.contains_key(n)
                    && grown(s, additions).budget.contains_key(n)
                    && grown(s, additions).used[n] < grown(s, additions).budget[n]
                    && !grown(s, additions).fired.contains((n, g)),
{
    reveal(grown);
    reveal(growth_is_eligible);
    assert forall |n: int, g: nat|
        #[trigger] grown(s, additions).active.contains((n, g))
            implies s.active.contains((n, g)) || additions.contains((n, g)) by {
        if s.active.contains((n, g)) {
            assert(s.active.contains((n, g)) || additions.contains((n, g)));
        } else {
            union_membership(s.active, additions, n, g);
            assert(additions.contains((n, g)));
        }
    }
    assert forall |n: int, g: nat|
        #[trigger] grown(s, additions).active.contains((n, g))
            implies s.used.contains_key(n)
                && s.budget.contains_key(n)
                && s.used[n] < s.budget[n]
                && !s.fired.contains((n, g)) by {
        if s.active.contains((n, g)) {
            assert(s.used.contains_key(n));
            assert(s.budget.contains_key(n));
            assert(s.used[n] < s.budget[n]);
            assert(!s.fired.contains((n, g)));
        } else {
            union_membership(s.active, additions, n, g);
            assert(additions.contains((n, g)));
            addition_is_eligible(s, additions, n, g);
        }
    }
}

pub proof fn growth_after_firing_preserves_single_use(
    s: TurnState,
    first_additions: Set<(int, nat)>,
    n: int,
    g: nat,
    later_additions: Set<(int, nat)>,
)
    requires
        growth_is_eligible(s, first_additions),
        fireable(grown(s, first_additions), n, g),
        growth_is_eligible(
            withdrawn(fired_state(grown(s, first_additions), n, g), n, g),
            later_additions,
        ),
    ensures
        grown(
            withdrawn(fired_state(grown(s, first_additions), n, g), n, g),
            later_additions,
        ).fired.contains((n, g)),
        !grown(
            withdrawn(fired_state(grown(s, first_additions), n, g), n, g),
            later_additions,
        ).active.contains((n, g)),
        !fireable(
            grown(
                withdrawn(fired_state(grown(s, first_additions), n, g), n, g),
                later_additions,
            ),
            n,
            g,
        ),
{
    let before_fire = grown(s, first_additions);
    let after_fire = fired_state(before_fire, n, g);
    let after_withdrawal = withdrawn(after_fire, n, g);
    let after_regrowth = grown(after_withdrawal, later_additions);

    reveal(grown);
    reveal(fired_state);
    reveal(withdrawn);
    reveal(growth_is_eligible);
    fire_is_single_use(before_fire, n, g);
    assert(after_fire.fired.contains((n, g)));
    withdrawal_preserves_history(after_fire, n, g, n, g);
    assert(after_withdrawal.fired.contains((n, g)));
    growth_preserves_history(after_withdrawal, later_additions, n, g);
    assert(after_regrowth.fired.contains((n, g)));

    assert(!after_withdrawal.active.contains((n, g)));
    assert(!later_additions.contains((n, g)));
    assert(after_regrowth.active =~= after_withdrawal.active.union(later_additions));
    assert(!after_regrowth.active.contains((n, g)));
    assert(!fireable(after_regrowth, n, g));
}

pub proof fn withdrawal_cannot_reenable_firing(
    s: TurnState,
    n: int,
    g: nat,
)
    requires
        s.fired.contains((n, g)),
    ensures
        !withdrawn(s, n, g).active.contains((n, g)),
        withdrawn(s, n, g).fired.contains((n, g)),
{
    assert(!withdrawn(s, n, g).active.contains((n, g)));
    assert(withdrawn(s, n, g).fired.contains((n, g)));
}

pub open spec fn matches_through(expected: Seq<Seq<u8>>, stored: Seq<Seq<u8>>, end: int) -> bool {
    0 <= end <= expected.len()
        && end <= stored.len()
        && forall |i:int| 0 <= i < end ==> #[trigger] expected[i] == stored[i]
}

pub proof fn resume_prefix_at_any_record(
    generated: Seq<Seq<u8>>,
    persisted: Seq<Seq<u8>>,
    cut: int,
)
    requires
        matches_through(generated, persisted, cut),
    ensures
        persisted.subrange(0, cut) + generated.subrange(cut, generated.len() as int) == generated,
{
    let prefix = persisted.subrange(0, cut);
    let pending = generated.subrange(cut, generated.len() as int);
    assert(prefix + pending =~= generated);
}

pub proof fn divergence_survives_every_earlier_snapshot(
    generated: Seq<Seq<u8>>,
    persisted: Seq<Seq<u8>>,
    cut: int,
    difference: int,
)
    requires
        matches_through(generated, persisted, difference),
        0 <= cut <= difference,
        difference < generated.len(),
        difference < persisted.len(),
        generated[difference] != persisted[difference],
    ensures
        !matches_through(generated, persisted, difference + 1),
        matches_through(generated.subrange(cut, generated.len() as int),
            persisted.subrange(cut, persisted.len() as int), difference - cut),
        generated.subrange(cut, generated.len() as int)[difference - cut]
            != persisted.subrange(cut, persisted.len() as int)[difference - cut],
{
    let expected = generated.subrange(cut, generated.len() as int);
    let actual = persisted.subrange(cut, persisted.len() as int);
    assert forall |i:int| 0 <= i < difference - cut implies #[trigger] expected[i] == actual[i] by {
        assert(generated[cut + i] == persisted[cut + i]);
    }
}

}

fn main() {}
