use scarlett_core::fleet::{
    Allocation, FleetPolicy, FleetSnapshot, ModelTier, ResourceBudget, ResourceCharge, WorkState,
};

pub fn check(
    snapshot: &FleetSnapshot,
    policy: &FleetPolicy,
    selected: &[Allocation],
    seed: u64,
    round: u32,
) -> Result<(), String> {
    let context = |message: &str| format!("seed={seed} round={round}: {message}");
    let mut slots = 0u32;
    let mut auto = 0u32;
    let mut sol = 0u32;
    let mut charge = [0u128; 4];
    let mut owners: Vec<&str> = Vec::new();
    let mut work_ids: Vec<&str> = Vec::new();

    for worker in &snapshot.running {
        slots += 1;
        add_charge(&mut charge, worker.resources, 1);
        owners.push(worker.owner_id.as_str());
        if worker.model_tier == ModelTier::Auto {
            auto += 1
        } else {
            sol += 1
        }
    }
    if snapshot.reserved_slots != 0 {
        return Err(context("snapshot has unclassified reserved slots"));
    }
    for reservation in &snapshot.reservations {
        slots += u32::from(reservation.reserved_slots);
        add_charge(
            &mut charge,
            reservation.resources,
            reservation.reserved_slots,
        );
        owners.push(reservation.owner_id.as_str());
        if reservation.model_tier == ModelTier::SolLow {
            sol += u32::from(reservation.reserved_slots);
        }
    }

    for allocation in selected {
        let owner = allocation.owner_id.as_str();
        let id = allocation.work_id.as_str();
        if owners.contains(&owner) {
            return Err(context(&format!("duplicate ownership selected: {owner}")));
        }
        if work_ids.contains(&id) {
            return Err(context(&format!("duplicate work selected: {id}")));
        }
        let same_id_count = snapshot
            .backlog
            .iter()
            .filter(|work| work.work_id.as_str() == id)
            .count();
        let matches = snapshot
            .backlog
            .iter()
            .filter(|work| {
                work.work_id.as_str() == id
                    && work.owner_id.as_str() == owner
                    && work.repo_id.as_str() == allocation.repo_id.as_str()
                    && work.role == allocation.role
                    && work.model_tier == allocation.model_tier
                    && work.requested_resources == allocation.resources
                    && work.state == WorkState::Ready
            })
            .count();
        if same_id_count != 1 || matches != 1 {
            return Err(context(&format!(
                "selected work {id} does not map one-to-one to a unique ready backlog row"
            )));
        }
        owners.push(owner);
        work_ids.push(id);
        slots += 1;
        add_charge(&mut charge, allocation.resources, 1);
        if allocation.model_tier == ModelTier::SolLow {
            sol += 1
        }
    }

    if slots > u32::from(policy.global_cap) {
        return Err(context(&format!(
            "capacity leak: {slots} active slots exceeds {}",
            policy.global_cap
        )));
    }
    let selected_sol = selected
        .iter()
        .filter(|allocation| allocation.model_tier == ModelTier::SolLow)
        .count() as u32;
    let initial_sol = sol - selected_sol;
    let sol_ceiling = auto / u32::from(policy.sol_low_auto_ratio);
    if selected_sol > sol_ceiling.saturating_sub(initial_sol) {
        return Err(context(&format!(
            "wrong ratio: selected {selected_sol} SolLow over existing {initial_sol} and current ceiling {sol_ceiling}"
        )));
    }
    if !within(charge, policy.budgets) {
        return Err(context("resource budget leak"));
    }
    Ok(())
}

fn add_charge(total: &mut [u128; 4], charge: ResourceCharge, count: u16) {
    let count = u128::from(count);
    total[0] += u128::from(charge.builds) * count;
    total[1] += u128::from(charge.gpu_slots) * count;
    total[2] += u128::from(charge.memory_bytes) * count;
    total[3] += u128::from(charge.disk_bytes) * count;
}

fn within(total: [u128; 4], budget: ResourceBudget) -> bool {
    total[0] <= u128::from(budget.builds)
        && total[1] <= u128::from(budget.gpu_slots)
        && total[2] <= u128::from(budget.memory_bytes)
        && total[3] <= u128::from(budget.disk_bytes)
}
