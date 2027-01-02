use super::*;
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn edit(path: &str) -> String {
    format!(":100644 100644 aaaaaaa bbbbbbb M\0{path}\0")
}

fn listing(paths: &[&str]) -> String {
    paths
        .iter()
        .map(|path| format!("100644 {} 0\t{path}\0", "a".repeat(40)))
        .collect()
}

/// `app` is verified. It uses `util`, the macro crate `macros` (which needs
/// `syntax`) and, from its build script, `gen` (which needs `shared`).
fn workspace(checkout: &Path) -> Result<TrustedBuild, String> {
    for name in [
        "app/src/setup",
        "app/src/nested",
        "util/src",
        "macros/src",
        "syntax/src",
        "gen/src",
        "shared/src",
        "helpers/src",
        "other/src",
        "tools/gen",
    ] {
        fs::create_dir_all(checkout.join(name)).map_err(|error| error.to_string())?;
    }
    let root = Path::new(WORKSPACE);
    let package = |name: &str, kind: &str, extra: Value| {
        let mut targets = vec![json!({
            "kind": [kind], "name": name, "src_path": root.join(name).join("src/lib.rs")
        })];
        targets.extend(extra.as_array().cloned().unwrap_or_default());
        json!({"id": name, "name": name, "targets": targets,
            "manifest_path": root.join(name).join("Cargo.toml")})
    };
    let edge = |name: &str, kind: Value| json!({"pkg": name, "dep_kinds": [{"kind": kind}]});
    let metadata = json!({
        "workspace_members": ["app", "util", "macros", "gen", "helpers", "other"],
        "packages": [
            package("app", "lib", json!([
                {"kind": ["custom-build"], "src_path": root.join("app/src/setup/main.rs")}
            ])),
            package("util", "lib", json!([])),
            package("macros", "proc-macro", json!([])),
            package("syntax", "lib", json!([])),
            package("gen", "lib", json!([
                {"kind": ["bin"], "src_path": root.join("tools/gen/main.rs")}
            ])),
            package("shared", "lib", json!([])),
            package("helpers", "lib", json!([])),
            package("other", "lib", json!([])),
        ],
        "resolve": {"nodes": [
            {"id": "app", "deps": [edge("util", json!(null)), edge("macros", json!(null)),
                edge("gen", json!("build")), edge("helpers", json!("dev"))]},
            {"id": "util", "deps": [edge("other", json!("dev"))]},
            {"id": "macros", "deps": [edge("syntax", json!(null))]},
            {"id": "syntax", "deps": []},
            {"id": "gen", "deps": [edge("shared", json!(null)), edge("app", json!("dev"))]},
            {"id": "shared", "deps": []},
            {"id": "helpers", "deps": [edge("app", json!(null))]},
            {"id": "other", "deps": []},
        ]}
    });
    let tracked = listing(&[
        "app/Cargo.toml",
        "util/Cargo.toml",
        "app/src/nested/Cargo.toml",
    ]);
    TrustedBuild::parse(checkout, FixedPaths::read(checkout, &tracked)?, &metadata)
}

#[test]
fn repeated_wildcards_do_not_backtrack() {
    let glob = format!("{}z", "*a".repeat(80));
    assert!(!matches_name(&glob, &"a".repeat(160)));
    assert!(matches_name("*é*雪", "aé雪"));
    let segments = vec!["**".to_owned(); 80];
    assert!(matches_segments(&segments, &["a"; 160]));
    let mut missing = segments;
    missing.push("z".to_owned());
    assert!(!matches_segments(&missing, &["a"; 160]));
}

#[test]
fn patterns_match_whole_paths() -> TestResult {
    for (pattern, path, expected) in [
        ("a/src/**/*.rs", "a/src/lib.rs", true),
        ("a/src/**/*.rs", "a/src/x/y/z.rs", true),
        ("a/src/**/*.rs", "b/a/src/lib.rs", false),
        ("a/src/**/*.rs", "a/src/lib.rs.txt", false),
        ("a/src/*.rs", "a/src/x/y.rs", false),
        ("a/**", "a/anything/at/all", true),
        ("a/**", "ab/c", false),
        ("docs/*guide*.md", "docs/a-guide-b.md", true),
        ("docs/*guide*.md", "docs/a.md", false),
        ("README.md", "README.md", true),
        ("README.md", "readme.md", false),
    ] {
        assert_eq!(
            Pattern::parse(pattern)?.matches(path),
            expected,
            "{pattern} {path}"
        );
    }
    for pattern in [
        "", "/etc", "a//b", "../a", "a/./b", "a**/b", "a/?.rs", "a/[b].rs", "{a,b}",
    ] {
        assert!(Pattern::parse(pattern).is_err(), "{pattern}");
    }
    assert!(validate_patterns(&[]).is_err());
    assert!(validate_patterns(&["src/**".into(), "/x".into()]).is_err());
    Ok(())
}

#[test]
fn the_default_is_rust_source_of_the_verified_package() -> TestResult {
    let root = tempfile::tempdir()?;
    let root = root.path().canonicalize()?;
    let rules = workspace(&root)?.rules("app", &[])?;
    for raw in [
        edit("app/src/lib.rs"),
        edit("app/src/settings/build.rs"),
        ":000000 100644 0000000 bbbbbbb A\0app/src/new.rs\0".into(),
        ":100644 000000 aaaaaaa 0000000 D\0app/src/old.rs\0".into(),
        format!("{}{}", edit("app/src/a.rs"), edit("app/src/b/c.rs")),
    ] {
        assert_eq!(rules.check(&raw), Ok(()), "{raw:?}");
    }
    for path in [
        "app/src/data.txt",
        "app/link.rs",
        "app/src/nested/src/lib.rs",
        "util/src/lib.rs",
        "ci/link.sh",
        "vendor/dep/src/lib.rs",
        "README.md",
    ] {
        let error = rules.check(&edit(path)).err().ok_or(path)?;
        assert!(
            error.contains(path) && error.contains("Only the operator"),
            "{error}"
        );
    }
    let result = rules.check(&edit("app/tests/x.rs"));
    let Err(error) = result else {
        return Err("trusted test edit accepted".into());
    };
    assert!(error.contains("app/tests/x.rs") && error.contains("belongs to the trusted tests"), "{error}");
    // One bad path among good ones is enough.
    assert!(
        rules
            .check(&format!("{}{}", edit("app/src/a.rs"), edit("x")))
            .is_err()
    );
    Ok(())
}

#[test]
fn candidate_cannot_change_clause_tests_under_explicit_edit_policy() -> TestResult {
    let root = tempfile::tempdir()?;
    let root = root.path().canonicalize()?;
    let rules = workspace(&root)?.rules("app", &["**".into()])?;
    assert!(rules.check(&edit("app/tests/spec_001_behavior.rs")).is_err());
    assert!(rules.check(&edit(".scarlett/contracts/1.json")).is_err());
    assert!(rules.check(&edit("app/src/lib.rs")).is_ok());
    Ok(())
}

#[test]
fn build_time_files_stay_fixed_under_the_widest_policy() -> TestResult {
    let root = tempfile::tempdir()?;
    let root = root.path().canonicalize()?;
    let rules = workspace(&root)?.rules("app", &["**".into()])?;
    for path in [
        ".cargo/config.toml",
        "app/src/.CARGO/config",
        "app/Cargo.toml",
        "new/cargo.TOML",
        "Cargo.lock",
        "app/build.rs",
        "app/Build.rs",
        "app/src/setup/main.rs",
        "rust-toolchain",
        "app/rust-toolchain.toml",
        ".moon/tasks/all.yml",
        "app/moon.yml",
        ".github/workflows/ci.yml",
        ".gitlab-ci.yml",
        "app/Clippy.toml",
        ".config/nextest.toml",
        "app/.gitattributes",
        ".scarlett-verification-policy.json",
        "macros/src/lib.rs",
        "macros/README.md",
        "syntax/src/lib.rs",
        "gen/src/lib.rs",
        "shared/src/lib.rs",
        "tools/gen/helper.rs",
        "app/tests/regression.rs",
        "app/tests/acceptance/contract.rs",
        "app/TESTS/ACCEPTANCE/fixtures/input.json",
    ] {
        let error = rules.check(&edit(path)).err().ok_or(path)?;
        assert!(
            error.contains(path) && error.contains("no verifier policy"),
            "{error}"
        );
    }
    for path in [
        "app/src/build.rs",
        "util/src/lib.rs",
        "helpers/src/lib.rs",
        "other/src/lib.rs",
    ] {
        assert_eq!(rules.check(&edit(path)), Ok(()), "{path}");
    }
    // A build-time package may be the one that is verified.
    let own = workspace(&root)?.rules("macros", &[])?;
    assert_eq!(own.check(&edit("macros/src/lib.rs")), Ok(()));
    assert!(own.check(&edit("syntax/src/lib.rs")).is_err());
    assert!(workspace(&root)?.rules("absent", &[]).is_err());
    assert!(
        workspace(&root)?.rules("syntax", &[]).is_err(),
        "not a workspace member"
    );
    Ok(())
}

#[test]
fn only_ordinary_files_can_be_changed() {
    let fixed = FixedPaths::default();
    for raw in [
        ":000000 100755 0000000 bbbbbbb A\0src/new.rs\0",
        ":000000 120000 0000000 bbbbbbb A\0src/link.rs\0",
        ":000000 160000 0000000 bbbbbbb A\0src/module\0",
        ":100644 120000 aaaaaaa bbbbbbb T\0src/lib.rs\0",
        ":120000 120000 aaaaaaa bbbbbbb M\0src/lib.rs\0",
        ":120000 000000 aaaaaaa 0000000 D\0src/lib.rs\0",
        ":160000 160000 aaaaaaa bbbbbbb M\0src/lib.rs\0",
        ":100644 100755 aaaaaaa bbbbbbb M\0src/lib.rs\0",
        ":100644 100644 aaaaaaa bbbbbbb R100\0src/a.rs\0src/b.rs\0",
        ":100644 100644 aaaaaaa bbbbbbb U\0src/a.rs\0",
        "nonsense\0src/a.rs\0",
        "",
    ] {
        assert!(fixed.check(raw).is_err(), "{raw:?}");
    }
    assert!(
        fixed
            .check(":100644 100755 a b M\0src/lib.rs\0")
            .is_err_and(|error| error.contains("src/lib.rs"))
    );
}

#[test]
fn protected_links_protect_their_targets() -> TestResult {
    let root = tempfile::tempdir()?;
    for directory in ["src", "ci/cargo", "tests"] {
        fs::create_dir_all(root.path().join(directory))?;
    }
    for file in [
        "src/setup.rs",
        "src/cases.rs",
        "src/lib.rs",
        "ci/cargo/config.toml",
    ] {
        fs::write(root.path().join(file), "")?;
    }
    let link =
        |target: &str, path: &str| std::os::unix::fs::symlink(target, root.path().join(path));
    link("src/setup.rs", "build.rs")?;
    link("ci/cargo", ".cargo")?;
    link("../src/cases.rs", "tests/cases.rs")?;
    link("lib.rs", "src/alias.rs")?;
    let mut tracked = listing(&["Cargo.toml"]);
    for path in ["build.rs", ".cargo", "tests/cases.rs", "src/alias.rs"] {
        tracked.push_str(&format!("120000 {} 0\t{path}\0", "a".repeat(40)));
    }
    let fixed = FixedPaths::read(root.path(), &tracked)?;
    for path in ["src/setup.rs", "ci/cargo/config.toml", "src/cases.rs"] {
        assert!(fixed.check(&edit(path)).is_err(), "{path}");
    }
    assert_eq!(fixed.check(&edit("src/lib.rs")), Ok(()));

    // Without a target inside the checkout, no candidate can be judged.
    for target in ["src/absent.rs", "../outside.rs", "/usr"] {
        let _ = fs::remove_file(root.path().join("docs"));
        link(target, "docs")?;
        let error = FixedPaths::read(root.path(), &format!("120000 a 0\tdocs\0"))
            .err()
            .ok_or(target)?;
        assert!(error.contains("docs"), "{error}");
    }
    Ok(())
}

#[test]
fn build_time_packages_are_found_through_links() -> TestResult {
    let root = tempfile::tempdir()?;
    let root = root.path().canonicalize()?;
    fs::create_dir_all(root.join("real/deep/gen/src"))?;
    fs::create_dir_all(root.join("app/src"))?;
    for file in [
        "real/deep/gen/src/lib.rs",
        "app/src/one.rs",
        "app/src/two.rs",
    ] {
        fs::write(root.join(file), "")?;
    }
    // `gen` is reached through two links and has links of its own.
    let link = |target: &str, path: &str| std::os::unix::fs::symlink(target, root.join(path));
    link("real/deep", "middle")?;
    link("middle/gen", "gen")?;
    link("../../../../app/src/one.rs", "real/deep/gen/src/one.rs")?;
    link("../../../../app/src/two.rs", "real/deep/gen/src/two.rs")?;
    let mut tracked = listing(&["app/Cargo.toml", "real/deep/gen/Cargo.toml"]);
    for path in [
        "gen",
        "middle",
        "real/deep/gen/src/one.rs",
        "real/deep/gen/src/two.rs",
    ] {
        tracked.push_str(&format!("120000 a 0\t{path}\0"));
    }
    let package = |name: &str| {
        json!({"id": name, "name": name,
            "manifest_path": format!("{WORKSPACE}/{name}/Cargo.toml"),
            "targets": [{"kind": ["lib"], "src_path": format!("{WORKSPACE}/{name}/src/lib.rs")}]})
    };
    let metadata = json!({
        "workspace_members": ["app", "gen"],
        "packages": [package("app"), package("gen")],
        "resolve": {"nodes": [
            {"id": "app", "deps": [{"pkg": "gen", "dep_kinds": [{"kind": "build"}]}]},
            {"id": "gen", "deps": []},
        ]}
    });
    let build = TrustedBuild::parse(&root, FixedPaths::read(&root, &tracked)?, &metadata)?;
    let rules = build.rules("app", &["**".into()])?;
    for path in [
        "real/deep/gen/src/lib.rs",
        "app/src/one.rs",
        "app/src/two.rs",
    ] {
        assert!(rules.check(&edit(path)).is_err(), "{path}");
    }
    assert_eq!(rules.check(&edit("app/src/lib.rs")), Ok(()));
    Ok(())
}

#[tokio::test]
async fn unreadable_metadata_is_an_error() -> TestResult {
    let root = tempfile::tempdir()?;
    fs::create_dir(root.path().join("bin"))?;
    for program in ["/usr/bin/false", "/usr/bin/true"] {
        for name in ["cargo", "rustc"] {
            fs::copy(program, root.path().join("bin").join(name))?;
        }
        let build = TrustedBuild::read(
            root.path(),
            FixedPaths::default(),
            &root.path().join("bin/cargo"),
            &root.path().join("bin/rustc"),
            root.path(),
            FetchCancellation::Never,
        )
        .await;
        assert!(build.is_err(), "{program}");
    }
    for metadata in [json!({}), json!({"packages": [], "workspace_members": []})] {
        assert!(TrustedBuild::parse(root.path(), FixedPaths::default(), &metadata).is_err());
    }
    Ok(())
}
