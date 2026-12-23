pub const MAX_HOST_CANDIDATES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostCapacity {
    pub slots_available: u32,
    pub cpu_millis_available: u32,
    pub memory_mib_available: u64,
    pub gpu_slices_available: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostLocalityHint {
    pub cache_hit: bool,
    pub predicted_saved_ms: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostCandidate {
    pub host_id: u64,
    pub eligible: bool,
    pub capabilities: u64,
    pub privacy_domains: u64,
    pub capacity: HostCapacity,
    pub queue_delay_ms: u64,
    pub locality: HostLocalityHint,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PlacementRequirements {
    pub capabilities: u64,
    pub required_privacy_domains: u64,
    pub slots: u32,
    pub cpu_millis: u32,
    pub memory_mib: u64,
    pub gpu_slices: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostPlacement {
    pub host_id: u64,
    pub predicted_delay_ms: u64,
    pub uses_local_cache: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlacementError {
    TooManyCandidates,
    NoEligibleHost,
}

fn satisfies(candidate: HostCandidate, requirements: PlacementRequirements) -> bool {
    candidate.eligible
        && candidate.capabilities & requirements.capabilities == requirements.capabilities
        && candidate.privacy_domains & requirements.required_privacy_domains
            == requirements.required_privacy_domains
        && candidate.capacity.slots_available >= requirements.slots
        && candidate.capacity.cpu_millis_available >= requirements.cpu_millis
        && candidate.capacity.memory_mib_available >= requirements.memory_mib
        && candidate.capacity.gpu_slices_available >= requirements.gpu_slices
}

fn preferred(candidate: HostPlacement, current: HostPlacement) -> bool {
    (
        candidate.predicted_delay_ms,
        candidate.host_id,
        candidate.uses_local_cache,
    ) < (
        current.predicted_delay_ms,
        current.host_id,
        current.uses_local_cache,
    )
}

pub fn select_host(
    candidates: &[HostCandidate],
    requirements: PlacementRequirements,
) -> Result<HostPlacement, PlacementError> {
    if candidates.len() > MAX_HOST_CANDIDATES {
        return Err(PlacementError::TooManyCandidates);
    }

    let mut best = None;
    for candidate in candidates.iter().copied() {
        if !satisfies(candidate, requirements) {
            continue;
        }
        let placement = HostPlacement {
            host_id: candidate.host_id,
            predicted_delay_ms: candidate.queue_delay_ms,
            uses_local_cache: false,
        };
        if best.is_none_or(|current| preferred(placement, current)) {
            best = Some(placement);
        }
    }
    let baseline = best.ok_or(PlacementError::NoEligibleHost)?;

    for candidate in candidates.iter().copied() {
        if !satisfies(candidate, requirements) || !candidate.locality.cache_hit {
            continue;
        }
        let extra_queue_delay = candidate
            .queue_delay_ms
            .saturating_sub(baseline.predicted_delay_ms);
        if candidate.locality.predicted_saved_ms <= extra_queue_delay {
            continue;
        }
        let placement = HostPlacement {
            host_id: candidate.host_id,
            predicted_delay_ms: candidate
                .queue_delay_ms
                .saturating_sub(candidate.locality.predicted_saved_ms),
            uses_local_cache: true,
        };
        if best.is_none_or(|current| preferred(placement, current)) {
            best = Some(placement);
        }
    }

    match best {
        Some(placement) => Ok(placement),
        None => Ok(baseline),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUIREMENTS: PlacementRequirements = PlacementRequirements {
        capabilities: 0b0011,
        required_privacy_domains: 0b0101,
        slots: 1,
        cpu_millis: 500,
        memory_mib: 1024,
        gpu_slices: 1,
    };

    fn host(host_id: u64, queue_delay_ms: u64) -> HostCandidate {
        HostCandidate {
            host_id,
            eligible: true,
            capabilities: 0b1111,
            privacy_domains: 0b1101,
            capacity: HostCapacity {
                slots_available: 1,
                cpu_millis_available: 1_000,
                memory_mib_available: 2_048,
                gpu_slices_available: 1,
            },
            queue_delay_ms,
            locality: HostLocalityHint {
                cache_hit: false,
                predicted_saved_ms: 0,
            },
        }
    }

    #[test]
    fn rejects_each_host_that_fails_eligibility_capability_privacy_or_capacity() {
        let mut candidates = [
            host(1, 1),
            host(2, 2),
            host(3, 3),
            host(4, 4),
            host(5, 5),
            host(6, 6),
            host(7, 7),
        ];
        candidates[0].eligible = false;
        candidates[1].capabilities &= !0b0010;
        candidates[2].privacy_domains &= !0b0100;
        candidates[3].capacity.memory_mib_available = 1023;
        candidates[4].capacity.gpu_slices_available = 0;
        candidates[5].capacity.slots_available = 0;
        candidates[6].capacity.cpu_millis_available = 499;
        assert_eq!(
            select_host(&candidates, REQUIREMENTS),
            Err(PlacementError::NoEligibleHost)
        );

        let selected = select_host(&[host(9, 10)], REQUIREMENTS);
        assert_eq!(
            selected,
            Ok(HostPlacement {
                host_id: 9,
                predicted_delay_ms: 10,
                uses_local_cache: false,
            })
        );
    }

    #[test]
    fn admits_host_with_capacity_exactly_matching_every_requirement() {
        let mut candidate = host(42, 7);
        candidate.capacity = HostCapacity {
            slots_available: REQUIREMENTS.slots,
            cpu_millis_available: REQUIREMENTS.cpu_millis,
            memory_mib_available: REQUIREMENTS.memory_mib,
            gpu_slices_available: REQUIREMENTS.gpu_slices,
        };

        assert_eq!(
            select_host(&[candidate], REQUIREMENTS),
            Ok(HostPlacement {
                host_id: 42,
                predicted_delay_ms: 7,
                uses_local_cache: false,
            })
        );
    }

    #[test]
    fn locality_is_used_only_when_saved_time_exceeds_added_queue_delay() {
        let baseline = host(1, 100);
        let mut too_slow = host(2, 140);
        too_slow.locality = HostLocalityHint {
            cache_hit: true,
            predicted_saved_ms: 40,
        };
        let selected = select_host(&[baseline, too_slow], REQUIREMENTS);
        assert_eq!(
            selected,
            Ok(HostPlacement {
                host_id: 1,
                predicted_delay_ms: 100,
                uses_local_cache: false,
            })
        );

        too_slow.locality.predicted_saved_ms = 41;
        let selected = select_host(&[baseline, too_slow], REQUIREMENTS);
        assert_eq!(
            selected,
            Ok(HostPlacement {
                host_id: 2,
                predicted_delay_ms: 99,
                uses_local_cache: true,
            })
        );
    }

    #[test]
    fn chooses_best_locality_adjusted_host_across_candidates() {
        let baseline = host(1, 100);
        let mut first_local = host(2, 130);
        first_local.locality = HostLocalityHint {
            cache_hit: true,
            predicted_saved_ms: 50,
        };
        let mut second_local = host(3, 120);
        second_local.locality = HostLocalityHint {
            cache_hit: true,
            predicted_saved_ms: 40,
        };
        assert_eq!(
            select_host(&[baseline, first_local, second_local], REQUIREMENTS),
            Ok(HostPlacement {
                host_id: 2,
                predicted_delay_ms: 80,
                uses_local_cache: true,
            })
        );
    }

    #[test]
    fn tie_breaks_are_independent_of_input_order_and_candidate_count_is_bounded() {
        let selected = select_host(&[host(8, 20), host(3, 20)], REQUIREMENTS);
        assert_eq!(
            selected,
            Ok(HostPlacement {
                host_id: 3,
                predicted_delay_ms: 20,
                uses_local_cache: false,
            })
        );

        let candidates = [host(1, 1); MAX_HOST_CANDIDATES + 1];
        assert_eq!(
            select_host(&candidates, REQUIREMENTS),
            Err(PlacementError::TooManyCandidates)
        );
    }
}
