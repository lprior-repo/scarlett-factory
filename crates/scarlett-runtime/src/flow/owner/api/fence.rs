include!("fence_body.rs");

#[cfg_attr(flux, flux_rs::sig(fn(fenced: bool, expected: i32, actual: i32) -> bool[actual >= 0 && (!fenced || expected == actual)]))]
pub(super) fn permits(fenced: bool, expected: i32, actual: i32) -> bool {
    workflow_permits!(fenced, expected, actual)
}
