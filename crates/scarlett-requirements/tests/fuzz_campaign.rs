use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::process::Command;

const TARGETS: [(&str, &str); 2] = [("first-target", "first crash"), ("second_target", "second crash")];

#[test]
#[ignore = "requires nightly Rust and cargo-fuzz; run by fuzz CI"]
fn both_campaigns_report_crashes_from_every_discovered_target() -> Result<(), Box<dyn Error>> {
    let repo = tempfile::tempdir()?;
    let fuzz = repo.path().join("verification/fuzz");
    fs::write(repo.path().join("Cargo.toml"), "[workspace]\nmembers=[]\n")?;
    fs::create_dir_all(fuzz.join("fuzz_targets"))?;
    let mut manifest = String::from(
        "[package]\nname='campaign-fixture'\nversion='0.1.0'\nedition='2024'\n[workspace]\n\
         [package.metadata]\ncargo-fuzz=true\n[dependencies]\nlibfuzzer-sys='=0.4.13'\n",
    );
    for (target, seed) in TARGETS {
        write!(
            manifest,
            "\n[[bin]]\nname='{target}'\npath='fuzz_targets/{target}.rs'\ntest=false\n"
        )?;
        fs::write(
            fuzz.join("fuzz_targets").join(format!("{target}.rs")),
            format!(
                "#![no_main]\nuse libfuzzer_sys::fuzz_target;\n\
                 fuzz_target!(|data: &[u8]| assert_ne!(data, b{seed:?}));\n"
            ),
        )?;
        let corpus = fuzz.join("corpus").join(target);
        fs::create_dir_all(&corpus)?;
        fs::write(corpus.join("seed"), seed)?;
    }
    fs::write(fuzz.join("Cargo.toml"), manifest)?;
    for args in [vec!["init", "-q"], vec!["-c", "user.name=fixture", "-c", "user.email=fixture@example.invalid", "commit", "--allow-empty", "-qm", "base"], vec!["update-ref", "refs/remotes/origin/main", "HEAD"]] {
        assert!(Command::new("git").current_dir(repo.path()).args(args).status()?.success());
    }
    assert!(Command::new("git").current_dir(repo.path()).args(["add", "."]).status()?.success());

    for campaign in ["fuzz-pr", "fuzz-touched", "fuzz-nightly"] {
        let output = Command::new(env!("CARGO_BIN_EXE_scarlett-requirements"))
            .args([campaign, "--repo"])
            .arg(repo.path())
            .output()?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{campaign}: {stderr}");
        for (target, seed) in TARGETS {
            let artifacts = fuzz.join("artifacts").join(target);
            let crashes = fs::read_dir(&artifacts)?.collect::<Result<Vec<_>, _>>()?;
            assert_eq!(crashes.len(), 2, "{campaign}: {target}: {stderr}");
            assert!(crashes.iter().any(|entry| entry.file_name().to_string_lossy().starts_with("minimized-")));
            for crash in crashes {
                assert_eq!(fs::read(crash.path())?, seed.as_bytes());
                fs::remove_file(crash.path())?;
            }
        }
    }
    Ok(())
}
