//! Bounded Kani checks against Scarlett's production guard implementation.
//!
//! The path module is deliberately the production source, not a copied model.
#[path = "../../../crates/scarlett-core/src/guards.rs"]
mod guards;

#[cfg(kani)]
mod proofs {
    use super::guards;

    #[kani::proof]
    fn credit_guard_enforces_all_boundaries() {
        let remaining: u32 = kani::any();
        let cost: u32 = kani::any();
        let available: u32 = kani::any();
        let eligible = guards::eligible(remaining, cost, available);

        assert_eq!(eligible, remaining == 0 && cost > 0 && cost <= available);
        kani::cover!(eligible, "positive affordable credit with no remaining work");
        kani::cover!(remaining != 0, "work remains");
        kani::cover!(cost == 0, "zero-cost claim rejected");
        kani::cover!(cost > available, "insufficient credits rejected");
        kani::cover!(available == 0 && cost > 0 && remaining == 0,
            "exhausted credits reject otherwise-ready work");
        kani::cover!(cost == available && cost > 0 && remaining == 0,
            "exact credit boundary accepted");
    }

    #[kani::proof]
    fn generation_increment_rolls_over_without_wrapping() {
        let previous: u64 = kani::any();

        match guards::next_generation(previous) {
            Some(next) => {
                assert!(previous < u64::MAX);
                assert_eq!(next, previous + 1);
                assert!(next > previous);
                kani::cover!(previous == 0, "first generation is reachable");
            }
            None => {
                assert_eq!(previous, u64::MAX);
                kani::cover!(previous == u64::MAX, "generation exhaustion is reachable");
            }
        }
    }

    #[kani::proof]
    fn stale_generation_is_rejected() {
        let expected: u64 = kani::any();
        let supplied: u64 = kani::any();

        let is_current = guards::current(expected, supplied);
        assert_eq!(is_current, expected > 0 && expected == supplied);
        kani::cover!(expected == 0 && supplied == 0,
            "zero generation is rejected even when the supplied value matches");
        kani::cover!(expected > 0 && supplied == expected,
            "matching positive generation is accepted");
        kani::cover!(expected > 0 && supplied != expected,
            "positive current fence rejects a stale completion");
        if expected > 0 && supplied != expected {
            assert!(!is_current);
            assert!(!guards::publish(expected, supplied, true, true));
        }
    }

    #[kani::proof]
    fn publication_requires_current_verified_matching_artifact() {
        let expected: u64 = kani::any();
        let supplied: u64 = kani::any();
        let verified: bool = kani::any();
        let same_tree: bool = kani::any();

        let published = guards::publish(expected, supplied, verified, same_tree);
        assert_eq!(published,
            expected > 0 && expected == supplied && verified && same_tree);
        if !verified {
            assert!(!published);
        }
        if !same_tree {
            assert!(!published);
        }
        kani::cover!(published, "current independently verified matching artifact can publish");
        kani::cover!(expected > 0 && expected == supplied && !verified && same_tree,
            "verification failure blocks otherwise-current artifact");
        kani::cover!(expected > 0 && expected == supplied && verified && !same_tree,
            "tree mismatch blocks otherwise-verified artifact");
    }

    /// A bounded consumer trace: lease, lose/expire the attempt, refund its
    /// credit, re-lease under a new fence, reject the old result, then publish
    /// only the verified result from the recovered attempt.
    #[kani::proof]
    fn recovery_refunds_credit_and_fences_the_old_attempt() {
        let starting_generation: u64 = kani::any();
        // Two successful increments are the actual precondition for this trace.
        kani::assume(starting_generation <= u64::MAX - 2);
        kani::cover!(starting_generation == 0, "recovery from initial generation");
        kani::cover!(starting_generation == u64::MAX - 2,
            "recovery at the last generation with two increments available");

        let mut available = 1u32;
        assert!(guards::eligible(0, 1, available));
        let first_generation = guards::next_generation(starting_generation)
            .expect("assumption leaves first increment available");
        available -= 1;
        assert_eq!(available, 0);
        assert!(!guards::eligible(0, 1, available));

        // The failed or expired attempt returns its reserved unit of credit.
        available += 1;
        assert_eq!(available, 1);
        let recovered_generation = guards::next_generation(first_generation)
            .expect("assumption leaves recovery increment available");
        assert!(recovered_generation > first_generation);
        assert!(guards::eligible(0, 1, available));

        // A late result from the expired attempt cannot publish after recovery.
        assert!(!guards::current(recovered_generation, first_generation));
        assert!(!guards::publish(recovered_generation, first_generation, true, true));
        assert!(guards::publish(recovered_generation, recovered_generation, true, true));
        kani::cover!(available == 1 && recovered_generation > first_generation,
            "recovery reclaims credit under a strictly newer fence");
    }
}
