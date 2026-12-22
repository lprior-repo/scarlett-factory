use std::path::Path;
use std::process::Command;

use scarlett_runtime::embed::local::{Error, LocalBge};

const CHILD_TEST_FLAG: &str = "SCARLETT_ORT_NOT_A_LIBRARY_CHILD";
const HELPER_TEST_NAME: &str = "ort_not_a_library::non_library_file_returns_ort_init_error";
const ASSERTION_COMPLETED: &str = "ISOLATED_ORT_NOT_A_LIBRARY_ASSERTIONS_PASSED";

#[test]
fn non_library_file_returns_ort_init_error() -> Result<(), Box<dyn std::error::Error>> {
    // ORT initialization is process-global; run this case outside the parallel test process.
    if std::env::var_os(CHILD_TEST_FLAG).is_some()
        && std::env::args_os().any(|arg| arg == "--exact")
    {
        assert_non_library_file_returns_ort_init_error()?;
        eprintln!("{ASSERTION_COMPLETED}");
        return Ok(());
    }

    let output = Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            HELPER_TEST_NAME,
            "--nocapture",
            "--test-threads=1",
        ])
        .env(CHILD_TEST_FLAG, "1")
        .output()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let named_test_passed = stdout
        .lines()
        .any(|line| line == format!("test {HELPER_TEST_NAME} ... ok"));
    let one_test_passed = stdout.lines().any(|line| {
        line.starts_with("test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; ")
            && line.contains(" filtered out; finished in ")
    });
    let assertions_ran = stderr.lines().any(|line| line == ASSERTION_COMPLETED);
    if !output.status.success() || !named_test_passed || !one_test_passed || !assertions_ran {
        return Err(format!(
            "isolated {HELPER_TEST_NAME} failed or did not run assertions:\n{stdout}{stderr}"
        )
        .into());
    }
    eprint!("{stderr}");
    Ok(())
}

fn assert_non_library_file_returns_ort_init_error() -> Result<(), Box<dyn std::error::Error>> {
    let not_a_library = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let Err(Error::OrtInit(message)) =
        LocalBge::load(Path::new("/nonexistent/model"), &not_a_library)
    else {
        return Err("load of a non-library file must return OrtInit".into());
    };
    assert!(message.contains("Cargo.toml"), "{message}");
    Ok(())
}
