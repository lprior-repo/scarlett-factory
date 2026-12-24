#[path = "fleet_trial/mod.rs"]
mod trial;

use std::env;

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let mut mode = None;
    let mut seed = trial::DEFAULT_SEED;
    let mut seed_only = false;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--smoke" if mode.is_none() => mode = Some((trial::SMOKE_SEEDS, "smoke")),
            "--full" if mode.is_none() => mode = Some((trial::FULL_SEEDS, "full")),
            "--seed" => {
                let value = args.next().ok_or("--seed requires an unsigned integer")?;
                seed = value
                    .parse::<u64>()
                    .map_err(|_| format!("invalid seed: {value}"))?;
                seed_only = true;
            }
            _ => {
                return Err(format!(
                    "unexpected argument: {arg}; use --smoke or --full [--seed N]"
                ));
            }
        }
    }
    let (mut seeds, mut label) = match mode {
        Some(mode) => mode,
        None if seed_only => (1, "seed"),
        None => return Err("choose --smoke or --full [--seed N]".to_owned()),
    };
    if seed_only {
        seeds = 1;
        label = "seed";
    }
    let result = trial::run(seeds, seed)?;
    println!(
        "fleet_trial mode={label} seeds={seeds} base_seed={seed} operations={} ratio_checks={} selected_allocations={}",
        result.operations, result.ratio_checks, result.selected_allocations
    );
    Ok(())
}
