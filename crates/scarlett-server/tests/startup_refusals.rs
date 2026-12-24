//! A configuration the server must refuse before it touches its database.

use std::error::Error;
use std::process::{Command, Stdio};

#[test]
fn a_bad_funding_policy_stops_the_start_with_a_message_and_no_panic() -> Result<(), Box<dyn Error>>
{
    let home = tempfile::tempdir()?;
    let broken = home.path().join("broken.json");
    std::fs::write(&broken, r#"{"entries":[{"logicalTurnId":"t"}]}"#)?;
    let empty = home.path().join("empty.json");
    std::fs::write(&empty, r#"{"entries":[]}"#)?;
    for (policy, problem) in [
        (broken.as_os_str(), "missing field"),
        (empty.as_os_str(), "between 1 and 4096 entries"),
        (
            home.path().join("absent.json").as_os_str(),
            "could not be read",
        ),
        ("relative.json".as_ref(), "must be absolute"),
        ("".as_ref(), "not a valid path"),
    ] {
        // Nothing listens on the database port: reaching it would be a different error.
        let output = Command::new(env!("CARGO_BIN_EXE_dev"))
            .current_dir(home.path())
            .env_clear()
            .env("HOME", home.path())
            .env("DATABASE_URL", "postgres://nobody@127.0.0.1:1/none")
            .env("SCARLETT_SKIP_DOTENV", "true")
            .env("SCARLETT_FUNDING_POLICY", policy)
            .stdin(Stdio::null())
            .output()?;
        let text = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{policy:?}: {text}");
        assert!(
            text.contains("SCARLETT_FUNDING_POLICY cannot be used"),
            "{policy:?}: {text}"
        );
        assert!(text.contains(problem), "{policy:?}: {text}");
        assert!(!text.contains("panicked"), "{policy:?}: {text}");
    }
    Ok(())
}
