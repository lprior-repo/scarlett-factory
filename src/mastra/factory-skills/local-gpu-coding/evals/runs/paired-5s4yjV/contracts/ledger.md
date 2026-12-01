# Atomic ledger contract v1
Implement a Rust 2024 library `bench_subject`, core/std only. No heap allocation, unsafe, panics, globals or I/O. Eight fixed accounts numbered 0..=7. All public types derive Debug, PartialEq, Eq; Transfer also Copy, Clone; Ledger also Clone. Ledger representation is private.

```rust
pub struct Transfer { pub from: u8, pub to: u8, pub amount: u64 }
pub enum ApplyError {
    StaleRevision,
    RevisionOverflow,
    InvalidAccount { operation: usize },
    InsufficientFunds { operation: usize },
    BalanceOverflow { operation: usize },
}
pub struct Ledger { /* private representation chosen by implementer */ }
impl Ledger {
    pub fn new(balances: [u64; 8], revision: u64) -> Self;
    pub fn balances(&self) -> &[u64; 8];
    pub fn revision(&self) -> u64;
    pub fn apply(&mut self, expected_revision: u64, operations: &[Transfer]) -> Result<u64, ApplyError>;
}
```

apply is an atomic, ordered batch:
1. Check expected_revision equals current revision FIRST, including empty batches. Otherwise StaleRevision; nothing changes.
2. Empty operations: return current revision; do not increment, even at u64::MAX.
3. A nonempty batch at revision u64::MAX returns RevisionOverflow before inspecting any operation.
4. Process operations in slice order against the tentative state produced by earlier operations. For each operation, both account IDs must be valid, otherwise InvalidAccount with zero-based operation index. This includes self-transfers and zero amounts.
5. A valid self-transfer is a no-op regardless of amount, including u64::MAX and a zero balance. Do not check funds or credit overflow for self-transfers.
6. For a non-self transfer, check source balance >= amount first (InsufficientFunds), then checked destination addition (BalanceOverflow), then apply both balance changes. Zero amount is valid.
7. On ANY error, original balances AND original revision remain exactly unchanged, even if earlier operations were valid.
8. On success of ANY nonempty batch, including all no-ops, commit all tentative balances and increment revision exactly once. Return that new revision.

No arbitrary maximum batch size. Work terminates after at most the supplied operation count. Do not validate only against the initial balances: earlier transfers can fund later ones. Do not reject sums of balances exceeding u64::MAX; each individual balance has u64 semantics.
