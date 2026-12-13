pub struct Transfer {
    pub from: u8,
    pub to: u8,
    pub amount: u64,
}

impl Clone for Transfer {
    fn clone(&self) -> Self {
        *self
    }
}

impl Copy for Transfer {}

impl PartialEq for Transfer {
    fn eq(&self, other: &Self) -> bool {
        self.from == other.from && self.to == other.to && self.amount == other.amount
    }
}

impl Eq for Transfer {}

impl core::fmt::Debug for Transfer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Transfer")
            .field("from", &self.from)
            .field("to", &self.to)
            .field("amount", &self.amount)
            .finish()
    }
}

pub enum ApplyError {
    StaleRevision,
    RevisionOverflow,
    InvalidAccount { operation: usize },
    InsufficientFunds { operation: usize },
    BalanceOverflow { operation: usize },
}

impl PartialEq for ApplyError {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ApplyError::StaleRevision, ApplyError::StaleRevision) => true,
            (ApplyError::RevisionOverflow, ApplyError::RevisionOverflow) => true,
            (
                ApplyError::InvalidAccount { operation: a },
                ApplyError::InvalidAccount { operation: b },
            ) => a == b,
            (
                ApplyError::InsufficientFunds { operation: a },
                ApplyError::InsufficientFunds { operation: b },
            ) => a == b,
            (
                ApplyError::BalanceOverflow { operation: a },
                ApplyError::BalanceOverflow { operation: b },
            ) => a == b,
            _ => false,
        }
    }
}

impl Eq for ApplyError {}

impl core::fmt::Debug for ApplyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ApplyError::StaleRevision => write!(f, "StaleRevision"),
            ApplyError::RevisionOverflow => write!(f, "RevisionOverflow"),
            ApplyError::InvalidAccount { operation } => {
                write!(f, "InvalidAccount {{ operation: {} }}", operation)
            }
            ApplyError::InsufficientFunds { operation } => {
                write!(f, "InsufficientFunds {{ operation: {} }}", operation)
            }
            ApplyError::BalanceOverflow { operation } => {
                write!(f, "BalanceOverflow {{ operation: {} }}", operation)
            }
        }
    }
}

pub struct Ledger {
    balances: [u64; 8],
    revision: u64,
}

impl Ledger {
    pub fn new(balances: [u64; 8], revision: u64) -> Self {
        Ledger { balances, revision }
    }

    pub fn balances(&self) -> &[u64; 8] {
        &self.balances
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn apply(&mut self, expected_revision: u64, operations: &[Transfer]) -> Result<u64, ApplyError> {
        if expected_revision != self.revision {
            return Err(ApplyError::StaleRevision);
        }

        if operations.is_empty() {
            return Ok(self.revision);
        }

        if self.revision == u64::MAX {
            return Err(ApplyError::RevisionOverflow);
        }

        let mut tentative = self.balances;

        for (i, op) in operations.iter().enumerate() {
            if op.from > 7 || op.to > 7 {
                #[cfg(feature = "negative-control")]
                {
                    self.balances = tentative;
                }
                return Err(ApplyError::InvalidAccount { operation: i });
            }

            if op.from == op.to {
                continue;
            }

            if tentative[op.from] < op.amount {
                #[cfg(feature = "negative-control")]
                {
                    self.balances = tentative;
                }
                return Err(ApplyError::InsufficientFunds { operation: i });
            }

            let new_dest = tentative[op.to].checked_add(op.amount);
            if new_dest.is_none() {
                #[cfg(feature = "negative-control")]
                {
                    self.balances = tentative;
                }
                return Err(ApplyError::BalanceOverflow { operation: i });
            }

            tentative[op.from] = tentative[op.from] - op.amount;
            tentative[op.to] = new_dest.unwrap();

            #[cfg(feature = "negative-control")]
            {
                self.balances = tentative;
            }
        }

        self.balances = tentative;
        self.revision = self.revision + 1;
        Ok(self.revision)
    }
}

impl PartialEq for Ledger {
    fn eq(&self, other: &Self) -> bool {
        self.balances == other.balances && self.revision == other.revision
    }
}

impl Eq for Ledger {}

impl Clone for Ledger {
    fn clone(&self) -> Self {
        Ledger {
            balances: self.balances,
            revision: self.revision,
        }
    }
}

impl core::fmt::Debug for Ledger {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Ledger")
            .field("balances", &self.balances)
            .field("revision", &self.revision)
            .finish()
    }
}
