use std::{error::Error, fs, path::Path, process::ExitStatus, time::Duration};
use tokio::{process::Command, time::timeout};

const GUARDS: &str = include_str!("../../scarlett-core/src/guards.rs");
const LEASE: &str = include_str!("../../scarlett-core/src/lease.rs");
const TRACE: &str = r#"
fn main() -> Result<(), &'static str> {
    let mut leases = lease::LeasePool::<2>::new();
    let old = leases.acquire(0).map_err(|_| "initial assignment")?;
    if !leases.force_revoke() { return Err("expiry"); }
    let new = leases.acquire(1).map_err(|_| "reassignment")?;
    if old >= new || !guards::current(new, new) || !guards::publish(new, new, true, true) {
        return Err("current completion was lost");
    }
    let accepted = guards::current(new, old);
    let published = guards::publish(new, old, true, true);
    if accepted && published { std::process::exit(42); }
    if accepted || published { return Err("inconsistent stale fence"); }
    Ok(())
}
"#;

async fn run_trace(root: &Path, guards: &str) -> Result<ExitStatus, Box<dyn Error>> {
    fs::write(root.join("guards.rs"), guards)?;
    let mut compiler = Command::new("rustc");
    compiler.current_dir(root).kill_on_drop(true)
        .args(["--edition=2024", "--cap-lints=allow", "probe.rs", "-o", "probe"]);
    let built = timeout(Duration::from_secs(10), compiler.status()).await??;
    if !built.success() {
        return Err("the negative control must compile before its result is meaningful".into());
    }
    let mut probe = Command::new(root.join("probe"));
    probe.current_dir(root).kill_on_drop(true);
    Ok(timeout(Duration::from_secs(2), probe.status()).await??)
}

#[tokio::test]
async fn reassignment_rejects_the_old_completion_and_kills_an_unfenced_mutant()
-> Result<(), Box<dyn Error>> {
    let temp = tempfile::tempdir()?;
    fs::write(temp.path().join("lease.rs"), LEASE)?;
    fs::write(temp.path().join("probe.rs"), format!("mod lease; mod guards;\n{TRACE}"))?;
    let control = run_trace(temp.path(), GUARDS).await?;
    assert_eq!(control.code(), Some(0));
    let mutant = GUARDS.replacen("\n    expected > 0 && expected == supplied\n", "\n    expected > 0\n", 1);
    let unfenced = run_trace(temp.path(), &mutant).await?;
    assert_eq!(unfenced.code(), Some(42), "stale completion was not exposed by the control");
    Ok(())
}
