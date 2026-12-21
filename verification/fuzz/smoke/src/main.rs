use scarlett_contract_fuzz::{
    check_js_date_seed, check_run_state_seed, check_transition_policy_seed, fuzz_js_date,
    fuzz_run_state_transition, fuzz_transition_policy,
};
use std::fs;
use std::path::Path;

fn main() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("../corpus");
    let lanes: [(&str, fn(&[u8]), fn(&[u8])); 3] = [
        ("transition_policy", fuzz_transition_policy, check_transition_policy_seed),
        ("run_state_transition", fuzz_run_state_transition, check_run_state_seed),
        ("js_date", fuzz_js_date, check_js_date_seed),
    ];
    let mut count = 0usize;
    for (lane, apply, check_seed) in lanes {
        let mut entries = fs::read_dir(corpus.join(lane))
            .expect("seed corpus is present")
            .map(|entry| entry.expect("corpus entry is readable").path())
            .collect::<Vec<_>>();
        entries.sort();
        assert!(!entries.is_empty(), "{lane} has no seed corpus");
        for path in entries {
            let bytes = fs::read(path).expect("seed is readable");
            assert!(bytes.len() <= 4096, "seed exceeds target input bound");
            check_seed(&bytes);
            apply(&bytes);
            count += 1;
        }
    }
    println!("offline fuzz smoke: {count} seeds accepted");
}
