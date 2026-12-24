#![cfg(feature = "quint-mbt")]

use engine::domain::{ControlCmd, ControlPlaneEngine, JobStatus, VerifiedStateMachine};
use quint_connect::*;
use serde::Deserialize;
use std::collections::BTreeMap;

#[derive(Eq, PartialEq, Deserialize, Debug)]
struct SpecJobSlot {
    tenant_id: i64,
    status: String,
    fence: i64,
    idem_key: i64,
}

#[derive(Eq, PartialEq, Deserialize, Debug)]
struct ControlSpecState {
    #[serde(rename = "control_plane_small::control_plane::slots")]
    slots: BTreeMap<i64, SpecJobSlot>,
    #[serde(rename = "control_plane_small::control_plane::global_fence")]
    global_fence: i64,
}

fn status_str(st: JobStatus) -> String {
    match st {
        JobStatus::Empty => "Empty",
        JobStatus::Queued => "Queued",
        JobStatus::Running => "Running",
        JobStatus::Completed => "Completed",
        JobStatus::Revoked => "Revoked",
    }
    .to_string()
}

impl State<ControlPlaneDriver> for ControlSpecState {
    fn from_driver(driver: &ControlPlaneDriver) -> Result<Self> {
        let mut slots = BTreeMap::new();
        for (idx, slot) in driver.engine.slots_all().iter().enumerate() {
            slots.insert(
                idx as i64,
                SpecJobSlot {
                    tenant_id: slot.tenant_id as i64,
                    status: status_str(slot.status),
                    fence: slot.fence as i64,
                    idem_key: slot.idempotency_key as i64,
                },
            );
        }
        Ok(ControlSpecState {
            slots,
            global_fence: driver.engine.global_fence() as i64,
        })
    }
}

#[derive(Default)]
struct ControlPlaneDriver {
    engine: ControlPlaneEngine<4>,
}

impl Driver for ControlPlaneDriver {
    type State = ControlSpecState;

    fn step(&mut self, step: &Step) -> Result {
        switch!(step {
            init => {
                self.engine = ControlPlaneEngine::new();
            }
            submit(tenant_id: i64, idem_key: i64) => {
                self.engine
                    .apply(ControlCmd::Submit {
                        tenant_id: tenant_id as u16,
                        idem_key: idem_key as u64,
                    })
                    .expect("Quint spec guard guaranteed submit succeeds");
            }
            start(tenant_id: i64, slot: i64) => {
                self.engine
                    .apply(ControlCmd::Start {
                        tenant_id: tenant_id as u16,
                        slot: slot as u16,
                    })
                    .expect("Quint spec guard guaranteed start succeeds");
            }
            complete(tenant_id: i64, slot: i64) => {
                let current_fence = self
                    .engine
                    .slot(slot as usize)
                    .expect("slot in bounds")
                    .fence;
                self.engine
                    .apply(ControlCmd::Complete {
                        tenant_id: tenant_id as u16,
                        slot: slot as u16,
                        fence: current_fence,
                    })
                    .expect("Quint spec guard guaranteed complete succeeds");
            }
            revoke(tenant_id: i64, slot: i64) => {
                self.engine
                    .apply(ControlCmd::Revoke {
                        tenant_id: tenant_id as u16,
                        slot: slot as u16,
                    })
                    .expect("Quint spec guard guaranteed revoke succeeds");
            }
        })
    }
}

#[quint_run(
    spec = "../../specs/control_plane.qnt",
    main = "control_plane_small",
    max_samples = 500
)]
fn quint_control_plane_conformance() -> impl Driver {
    ControlPlaneDriver::default()
}
