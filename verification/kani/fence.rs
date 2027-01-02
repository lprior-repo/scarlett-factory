#![forbid(unsafe_code)]

#[path = "../../crates/scarlett-runtime/src/flow/owner/api/fence.rs"]
mod fence;

#[kani::proof]
fn permits_all_inputs() {
    let fenced: bool = kani::any();
    let expected: i32 = kani::any();
    let actual: i32 = kani::any();
    let result = fence::permits(fenced, expected, actual);
    if actual < 0 {
        assert!(!result);
    } else if fenced {
        assert_eq!(result, expected == actual);
    } else {
        assert!(result);
    }
    if result && fenced {
        assert!(expected >= 0);
    }
    kani::cover!(result && fenced && actual == 0, "zero matching fence");
    kani::cover!(
        result && fenced && actual == i32::MAX,
        "maximum matching fence"
    );
    kani::cover!(
        result && !fenced && expected == i32::MIN,
        "unfenced ignores expected"
    );
    kani::cover!(
        !result && !fenced && actual == i32::MIN,
        "negative unfenced rejected"
    );
    kani::cover!(
        !result && fenced && expected == actual && actual == -1,
        "negative matching fence rejected"
    );
    kani::cover!(
        !result && fenced && actual >= 0 && expected < actual,
        "stale fence rejected"
    );
    kani::cover!(
        !result && fenced && actual >= 0 && expected > actual,
        "future fence rejected"
    );
}
