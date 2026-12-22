#![cfg(feature = "quint-mbt")]

use engine::LeasePool;
use quint_connect::*;
use serde::Deserialize;
use std::collections::BTreeMap;

/// Mirrors the state variables in `specs/lease_pool.qnt`.
#[derive(Eq, PartialEq, Deserialize, Debug)]
struct SpecState {
    #[serde(rename = "lease_pool_3::lease_pool::owner")]
    owner: i64,
    #[serde(rename = "lease_pool_3::lease_pool::fence")]
    fence: i64,
    #[serde(rename = "lease_pool_3::lease_pool::last_seen")]
    last_seen: BTreeMap<i64, i64>,
}

impl State<LeaseDriver> for SpecState {
    fn from_driver(driver: &LeaseDriver) -> Result<Self> {
        let owner = match driver.pool.owner() {
            None => -1,
            Some(id) => id as i64,
        };
        let mut last_seen = BTreeMap::new();
        for (idx, &tok) in driver.pool.last_seen_all().iter().enumerate() {
            last_seen.insert(idx as i64, tok as i64);
        }
        Ok(SpecState {
            owner,
            fence: driver.pool.fence() as i64,
            last_seen,
        })
    }
}

#[derive(Default)]
struct LeaseDriver {
    pool: LeasePool<3>,
}

impl Driver for LeaseDriver {
    type State = SpecState;

    fn step(&mut self, step: &Step) -> Result {
        switch!(step {
            init => {
                self.pool = LeasePool::new();
            }
            acquire(node: i64) => {
                self.pool
                    .acquire(node as usize)
                    .expect("Quint spec guard guaranteed acquire succeeds");
            }
            release(node: i64) => {
                self.pool
                    .release(node as usize)
                    .expect("Quint spec guard guaranteed release succeeds");
            }
            force_revoke => {
                assert!(
                    self.pool.force_revoke(),
                    "Quint spec guard guaranteed lease was active"
                );
            }
        })
    }
}

#[quint_run(
    spec = "../../specs/lease_pool.qnt",
    main = "lease_pool_3",
    max_samples = 500
)]
fn quint_lease_pool_conformance() -> impl Driver {
    LeaseDriver::default()
}
