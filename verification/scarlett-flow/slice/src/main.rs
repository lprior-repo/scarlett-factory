//! Certification entry point. Pure in-memory: no files, network or processes.

fn main() {
    let mut failed = 0;
    for (name, passed) in scarlett_flow_slice::certify_recorded() {
        println!("{} {}", if passed { "PASS" } else { "FAIL" }, name);
        if !passed {
            failed += 1;
        }
    }
    if failed == 0 {
        println!("scarlett-flow slice: certified");
    } else {
        println!("scarlett-flow slice: {failed} case(s) failed");
        std::process::exit(1);
    }
}
