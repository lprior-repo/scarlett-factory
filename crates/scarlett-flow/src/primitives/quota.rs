#![forbid(unsafe_code)]

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuotaLimits {
    pub max_payload_bytes: u64,
    pub max_log_records: u64,
    pub max_log_bytes: u64,
}

impl QuotaLimits {
    pub const fn new(max_payload_bytes: u64, max_log_records: u64, max_log_bytes: u64) -> Self {
        Self {
            max_payload_bytes,
            max_log_records,
            max_log_bytes,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QuotaUsage {
    payload_bytes: u64,
    log_records: u64,
    log_bytes: u64,
}

impl QuotaUsage {
    #[must_use]
    pub const fn payload_bytes(self) -> u64 {
        self.payload_bytes
    }

    #[must_use]
    pub const fn log_records(self) -> u64 {
        self.log_records
    }

    #[must_use]
    pub const fn log_bytes(self) -> u64 {
        self.log_bytes
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuotaError {
    PayloadBytes { requested: u64, limit: u64 },
    LogRecords { requested: u64, limit: u64 },
    LogBytes { requested: u64, limit: u64 },
    CounterOverflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuotaGuard {
    limits: QuotaLimits,
    usage: QuotaUsage,
}

impl QuotaGuard {
    pub const fn new(limits: QuotaLimits) -> Self {
        Self {
            limits,
            usage: QuotaUsage {
                payload_bytes: 0,
                log_records: 0,
                log_bytes: 0,
            },
        }
    }

    #[must_use]
    pub const fn limits(&self) -> QuotaLimits {
        self.limits
    }

    #[must_use]
    pub const fn usage(&self) -> QuotaUsage {
        self.usage
    }

    pub const fn charge_payload(&mut self, bytes: u64) -> Result<(), QuotaError> {
        let next = match self.usage.payload_bytes.checked_add(bytes) {
            Some(value) => value,
            None => return Err(QuotaError::CounterOverflow),
        };
        if bytes > self.limits.max_payload_bytes {
            return Err(QuotaError::PayloadBytes {
                requested: bytes,
                limit: self.limits.max_payload_bytes,
            });
        }
        assert!(
            self.usage.payload_bytes <= next,
            "payload usage must never decrease"
        );
        assert!(
            bytes <= next,
            "charged payload bytes must be counted in the new usage"
        );
        self.usage.payload_bytes = next;
        Ok(())
    }

    pub const fn charge_log(&mut self, records: u64, bytes: u64) -> Result<(), QuotaError> {
        let next_records = match self.usage.log_records.checked_add(records) {
            Some(value) => value,
            None => return Err(QuotaError::CounterOverflow),
        };
        let next_bytes = match self.usage.log_bytes.checked_add(bytes) {
            Some(value) => value,
            None => return Err(QuotaError::CounterOverflow),
        };
        if next_records > self.limits.max_log_records {
            return Err(QuotaError::LogRecords {
                requested: next_records,
                limit: self.limits.max_log_records,
            });
        }
        if next_bytes > self.limits.max_log_bytes {
            return Err(QuotaError::LogBytes {
                requested: next_bytes,
                limit: self.limits.max_log_bytes,
            });
        }
        assert!(
            self.usage.log_records <= next_records,
            "log record usage must never decrease"
        );
        assert!(
            self.usage.log_bytes <= next_bytes,
            "log byte usage must never decrease"
        );
        self.usage.log_records = next_records;
        self.usage.log_bytes = next_bytes;
        Ok(())
    }

    pub const fn charge(
        &mut self,
        payload_bytes: u64,
        log_records: u64,
        log_bytes: u64,
    ) -> Result<(), QuotaError> {
        let next_payload = match self.usage.payload_bytes.checked_add(payload_bytes) {
            Some(value) => value,
            None => return Err(QuotaError::CounterOverflow),
        };
        let next_records = match self.usage.log_records.checked_add(log_records) {
            Some(value) => value,
            None => return Err(QuotaError::CounterOverflow),
        };
        let next_log_bytes = match self.usage.log_bytes.checked_add(log_bytes) {
            Some(value) => value,
            None => return Err(QuotaError::CounterOverflow),
        };
        if payload_bytes > self.limits.max_payload_bytes {
            return Err(QuotaError::PayloadBytes {
                requested: payload_bytes,
                limit: self.limits.max_payload_bytes,
            });
        }
        if next_records > self.limits.max_log_records {
            return Err(QuotaError::LogRecords {
                requested: next_records,
                limit: self.limits.max_log_records,
            });
        }
        if next_log_bytes > self.limits.max_log_bytes {
            return Err(QuotaError::LogBytes {
                requested: next_log_bytes,
                limit: self.limits.max_log_bytes,
            });
        }
        assert!(
            self.usage.payload_bytes <= next_payload,
            "payload usage must never decrease"
        );
        assert!(
            self.usage.log_records <= next_records,
            "log record usage must never decrease"
        );
        assert!(
            self.usage.log_bytes <= next_log_bytes,
            "log byte usage must never decrease"
        );
        self.usage.payload_bytes = next_payload;
        self.usage.log_records = next_records;
        self.usage.log_bytes = next_log_bytes;
        Ok(())
    }

    pub const fn try_charge(
        &mut self,
        payload_bytes: u64,
        log_records: u64,
        log_bytes: u64,
    ) -> Result<(), QuotaError> {
        self.charge(payload_bytes, log_records, log_bytes)
    }
}

#[cfg(kani)]
mod verification {
    use super::*;

    #[kani::proof]
    fn rejected_charge_is_atomic() {
        let limits = QuotaLimits::new(32, 2, 64);
        let mut guard = QuotaGuard::new(limits);
        let before = guard.usage();
        let _ = guard.charge(33, 1, 1);
        assert!(guard.usage() == before);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cumulative_log_limits_are_checked_atomically() {
        let mut guard = QuotaGuard::new(QuotaLimits::new(256, 2, 10));
        assert_eq!(guard.charge_log(1, 6), Ok(()));
        let before = guard.usage();
        assert_eq!(
            guard.charge_log(2, 1),
            Err(QuotaError::LogRecords {
                requested: 3,
                limit: 2
            })
        );
        assert_eq!(guard.usage(), before);
        assert_eq!(
            guard.charge_log(1, 5),
            Err(QuotaError::LogBytes {
                requested: 11,
                limit: 10
            })
        );
        assert_eq!(guard.usage(), before);
    }

    #[test]
    fn combined_charge_does_not_partially_update() {
        let mut guard = QuotaGuard::new(QuotaLimits::new(8, 2, 10));
        assert_eq!(guard.charge(8, 1, 5), Ok(()));
        let before = guard.usage();
        assert_eq!(
            guard.charge(9, 1, 1),
            Err(QuotaError::PayloadBytes {
                requested: 9,
                limit: 8
            })
        );
        assert_eq!(guard.usage(), before);
    }
}
