use serde::{Deserialize, Serialize};

/// Recorded outcomes for a factory stage pass.
///
/// Shared by the operations UI and server-side metrics aggregation so both
/// sides use the same wire shape and arithmetic.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutcomeCounts {
    pub done: u64,
    pub canceled: u64,
    pub reworked: u64,
    pub in_flight: u64,
}

impl OutcomeCounts {
    /// Returns the total number of passes when it fits in a `u64`.
    pub fn total(self) -> Option<u64> {
        self.done
            .checked_add(self.canceled)?
            .checked_add(self.reworked)?
            .checked_add(self.in_flight)
    }

    /// Adds each outcome without wrapping a reported metric.
    pub fn checked_add(self, other: Self) -> Option<Self> {
        let combined = Self {
            done: self.done.checked_add(other.done)?,
            canceled: self.canceled.checked_add(other.canceled)?,
            reworked: self.reworked.checked_add(other.reworked)?,
            in_flight: self.in_flight.checked_add(other.in_flight)?,
        };
        combined.total()?;
        Some(combined)
    }
}

/// Queue totals and worker capacity from a project's live run-queue snapshot.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueCounts {
    pub queued: u64,
    pub claimed: u64,
    pub automated: u64,
    pub interactive: u64,
    pub slots: Option<QueueSlots>,
}

impl QueueCounts {
    /// Whether queued work is waiting while all reported run slots are occupied.
    pub fn capacity_saturated(self) -> bool {
        self.queued > 0 && self.slots.is_some_and(|slots| slots.in_use >= slots.cap)
    }

    /// Whether interactive work is waiting while all reported reply slots are occupied.
    pub fn interactive_capacity_saturated(self) -> bool {
        self.interactive > 0
            && self
                .slots
                .is_some_and(|slots| slots.interactive.in_use >= slots.interactive.cap)
    }
}

/// Configured and occupied worker capacity.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueSlots {
    pub in_use: u64,
    pub cap: u64,
    pub interactive: LaneSlots,
}

/// Capacity for interactive runs.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaneSlots {
    pub in_use: u64,
    pub cap: u64,
}

#[cfg(test)]
mod tests {
    use super::{LaneSlots, OutcomeCounts, QueueCounts, QueueSlots};

    #[test]
    fn outcome_totals_and_combination_are_checked() {
        let first = OutcomeCounts {
            done: 2,
            canceled: 1,
            reworked: 3,
            in_flight: 4,
        };
        let second = OutcomeCounts {
            done: 1,
            canceled: 2,
            reworked: 1,
            in_flight: 0,
        };
        assert_eq!(first.total(), Some(10));
        assert_eq!(
            first.checked_add(second),
            Some(OutcomeCounts {
                done: 3,
                canceled: 3,
                reworked: 4,
                in_flight: 4,
            })
        );
        assert_eq!(
            OutcomeCounts {
                done: u64::MAX,
                ..OutcomeCounts::default()
            }
            .checked_add(OutcomeCounts {
                done: 1,
                ..OutcomeCounts::default()
            }),
            None
        );
        assert_eq!(
            OutcomeCounts {
                done: u64::MAX,
                canceled: 1,
                ..OutcomeCounts::default()
            }
            .total(),
            None
        );
        assert_eq!(
            OutcomeCounts {
                done: u64::MAX,
                ..OutcomeCounts::default()
            }
            .checked_add(OutcomeCounts {
                canceled: 1,
                ..OutcomeCounts::default()
            }),
            None
        );
    }

    #[test]
    fn queue_saturation_requires_waiting_work_and_reported_full_capacity() {
        let queue = QueueCounts {
            queued: 1,
            claimed: 4,
            automated: 0,
            interactive: 1,
            slots: Some(QueueSlots {
                in_use: 4,
                cap: 4,
                interactive: LaneSlots { in_use: 2, cap: 2 },
            }),
        };
        assert!(queue.capacity_saturated());
        assert!(queue.interactive_capacity_saturated());
        assert!(!QueueCounts { queued: 0, ..queue }.capacity_saturated());
        assert!(
            !QueueCounts {
                interactive: 0,
                ..queue
            }
            .interactive_capacity_saturated()
        );
        assert!(
            !QueueCounts {
                slots: None,
                ..queue
            }
            .capacity_saturated()
        );
    }
}
