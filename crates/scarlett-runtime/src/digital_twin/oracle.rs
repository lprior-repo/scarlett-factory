use super::{Decision, Delivery, Durable, Fault, Observation};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Model {
    written: BTreeMap<u16, bool>,
}

impl Model {
    pub(super) fn predict(&mut self, input: Delivery, price: u32) -> Observation {
        let id = input.job;
        let decision = match self.written.get(&id) {
            Some(true) => Decision::AlreadyComplete,
            Some(false) => Decision::Reconciled,
            None => match input.fault {
                Fault::LostAcknowledgement => Decision::AwaitingReceipt,
                Fault::Duplicate => Decision::DuplicateBlocked,
                Fault::SpentBudget => Decision::BudgetBlocked,
                Fault::LostMachine => Decision::LostWorker,
                Fault::ExpiredLease => Decision::StaleClaim,
                Fault::VerifierOutage => Decision::Unverified,
                Fault::StaleParent => Decision::StaleParent,
                Fault::InterruptedWrite => Decision::NotCommitted,
                Fault::Clean => Decision::Published,
            },
        };
        match decision {
            Decision::AwaitingReceipt => { self.written.insert(id, false); }
            Decision::Reconciled | Decision::Published => { self.written.insert(id, true); }
            _ => {}
        }
        let state = match self.written.get(&id) {
            None => Durable::default(),
            Some(confirmed) => Durable {
                sealed: true, remote: Some(id), charges_microusd: u64::from(price), pushes: 1,
                result: confirmed.then_some(id),
            },
        };
        Observation { decision, state }
    }
}
