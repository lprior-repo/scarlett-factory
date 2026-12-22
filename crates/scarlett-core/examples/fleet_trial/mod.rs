mod oracle;
mod scenario;

pub const DEFAULT_SEED: u64 = 0xF1EE_7400_2026_1220;
pub const SMOKE_SEEDS: u64 = 32;
pub const FULL_SEEDS: u64 = 100_000;

#[derive(Default)]
pub struct Summary {
    pub operations: u64,
    pub ratio_checks: u64,
    pub selected_allocations: u64,
}

pub fn run(seed_count: u64, base_seed: u64) -> Result<Summary, String> {
    let mut summary = Summary::default();
    scenario::check_ratio_boundaries(base_seed, &mut summary)?;
    scenario::check_contract_boundaries(base_seed, &mut summary)?;
    for offset in 0..seed_count {
        let seed = base_seed.wrapping_add(offset);
        scenario::run_seed(seed, &mut summary)?;
    }
    Ok(summary)
}
