/// Accept only an unfiltered Cargo run where every test summary is green.
/// The caller must independently check exit status and bind the tested tree.
pub fn passed_tests(stdout: &str) -> Option<u64> {
    let mut count = 0u64;
    for summary in stdout
        .lines()
        .filter_map(|s| s.strip_prefix("test result: "))
    {
        let (passed, rest) = summary
            .strip_prefix("ok. ")?
            .split_once(" passed; 0 failed; 0 ignored;")?;
        if rest.contains(" filtered out")
            && !rest.ends_with(" 0 filtered out")
            && !rest.contains(" 0 filtered out;")
        {
            return None;
        }
        count = count.checked_add(passed.parse::<u64>().ok()?)?;
    }
    (count > 0).then_some(count)
}
