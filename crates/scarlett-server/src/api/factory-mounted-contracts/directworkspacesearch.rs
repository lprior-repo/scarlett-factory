use super::*;

#[tokio::test]
async fn direct_workspace_search_respects_globs_ignores_and_per_file_limits() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    fs::create_dir_all(fixture.checkout.join("src/nested"))?;
    for (path, content) in [
        (
            "src/nested/target.rs",
            "first marker\nsecond needle\nthird needle\n",
        ),
        ("src/other.ts", "Needle code\n"),
        ("src/nested/ignored.rs", "needle ignored"),
        ("src/nested/.gitignore", "ignored.rs\n"),
        (
            "src/nested/payload.bin",
            "needle hidden in a binary payload\n",
        ),
        ("outside.txt", "needle outside\n"),
        ("src/.private.rs", "needle hidden"),
    ] {
        fs::write(fixture.checkout.join(path), content)?;
    }
    let query = format!("?workspaceId={}", fixture.binding.key());
    let find = format!("/api/tools/find_files/execute{query}");
    let grep = format!("/api/tools/search_content/execute{query}");
    let (status, listing) = fixture
        .request(
            Method::POST,
            &find,
            Some(json!({"data":{"path":".","maxDepth":3,"pattern":["**/*.rs","**/*.ts"]}})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(
        listing,
        ".\nsrc\n\tnested\n\t\ttarget.rs\n\tother.ts\n\n2 directories, 2 files"
    );
    let (status, listing) = fixture
        .request(
            Method::POST,
            &find,
            Some(json!({"data":{"path":"src","maxDepth":1,"dirsOnly":true}})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{listing}");
    assert_eq!(
        listing,
        ".\nnested\n\n1 directory, 0 files (truncated at depth 1)"
    );
    let (status,results)=fixture.request(Method::POST,&grep,Some(json!({"data":{"pattern":"needle","path":"src/**/*.{rs,ts}","maxCount":1,"caseSensitive":false}}))).await?;
    assert_eq!(status, StatusCode::OK, "{results}");
    assert_eq!(
        results,
        "2 matches across 2 files\n---\nsrc/nested/target.rs:2:8: second needle\nsrc/other.ts:1:1: Needle code"
    );
    let (status, results) = fixture
        .request(
            Method::POST,
            &grep,
            Some(
                json!({"data":{"pattern":"second","path":"src/nested/target.rs","contextLines":1}}),
            ),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{results}");
    assert_eq!(
        results,
        "1 match across 1 file\n---\nsrc/nested/target.rs:1- first marker\nsrc/nested/target.rs:2:1: second needle\nsrc/nested/target.rs:3- third needle"
    );
    let (status, results) = fixture
        .request(
            Method::POST,
            &grep,
            Some(json!({"data":{"pattern":"needle","path":"src/nested/payload.bin"}})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{results}");
    assert_eq!(
        results,
        "0 matches across 0 files (1 file skipped: unsupported extension)\n---"
    );
    Ok(())
}

#[tokio::test]
async fn direct_workspace_listing_scopes_nested_ignore_rules_and_explicit_targets() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    for (directory, file) in [
        ("repos/repo/build", "ignored.ts"),
        ("repos/repo/src/build", "source.ts"),
        ("repos/repo/src/build", "component.tsx"),
        ("repos/repo/src/generated", "ignored.ts"),
        ("repos/repo/pkg/build", "package.ts"),
        ("repos/repo/pkg/generated", "generated.ts"),
    ] {
        fs::create_dir_all(fixture.checkout.join(directory))?;
        fs::write(fixture.checkout.join(directory).join(file), "")?;
    }
    fs::write(fixture.checkout.join("repos/repo/pkg/skip.log"), "")?;
    fs::write(fixture.checkout.join("repos/repo/pkg/keep.log"), "")?;
    fs::create_dir_all(fixture.checkout.join("node_modules/pkg"))?;
    fs::write(fixture.checkout.join("node_modules/pkg/index.js"), "")?;
    fs::write(
        fixture.checkout.join(".gitignore"),
        "repos/repo/build/\n*.log\n",
    )?;
    fs::write(
        fixture.checkout.join("repos/repo/src/.gitignore"),
        "generated/\n",
    )?;
    fs::write(
        fixture.checkout.join("repos/repo/pkg/.gitignore"),
        "*.log\n!keep.log\n",
    )?;

    let endpoint = format!(
        "/api/tools/find_files/execute?workspaceId={}",
        fixture.binding.key()
    );
    let list = async |data: Value| -> TestResult<String> {
        let (status, listing) = fixture
            .request(Method::POST, &endpoint, Some(json!({"data":data})))
            .await?;
        assert_eq!(status, StatusCode::OK, "{listing}");
        let Value::String(text) = listing else {
            return Err("expected workspace listing text".into());
        };
        Ok(text)
    };
    let listing =
        list(json!({"path":"repos/repo","maxDepth":3,"pattern":["**/*.ts","**/*.tsx"]})).await?;
    assert!(!listing.contains("ignored.ts"), "{listing}");
    assert!(
        listing.contains("\npkg\n\tbuild\n\t\tpackage.ts\n\tgenerated\n\t\tgenerated.ts"),
        "{listing}"
    );
    assert!(
        listing.contains("\nsrc\n\tbuild\n\t\tcomponent.tsx\n\t\tsource.ts"),
        "{listing}"
    );

    let listing = list(json!({"path":"repos/repo/build","maxDepth":2})).await?;
    assert_eq!(listing, ".\nignored.ts\n\n0 directories, 1 file");

    let listing = list(
        json!({"path":"repos/repo","maxDepth":3,"pattern":"**/*.ts","respectGitignore":false}),
    )
    .await?;
    assert!(listing.contains("\nbuild\n\tignored.ts"), "{listing}");
    assert!(listing.contains("\tgenerated\n\t\tignored.ts"), "{listing}");

    let listing = list(json!({"path":"repos/repo","maxDepth":4,"pattern":"**/*.log"})).await?;
    assert!(listing.contains("keep.log"), "{listing}");
    assert!(!listing.contains("skip.log"), "{listing}");

    let listing = list(json!({"path":"repos/repo","maxDepth":4,"pattern":"*.ts"})).await?;
    assert_eq!(
        listing,
        ".\npkg\n\tbuild\n\tgenerated\nsrc\n\tbuild\n\n5 directories, 0 files"
    );

    fs::create_dir_all(fixture.checkout.join("repos/other/build"))?;
    fs::write(fixture.checkout.join("repos/other/build/neighbor.ts"), "")?;
    let listing = list(json!({"path":"repos/other","maxDepth":3,"pattern":"**/*.ts"})).await?;
    assert!(listing.contains("neighbor.ts"), "{listing}");

    let listing = list(json!({"path":".","maxDepth":2})).await?;
    assert!(!listing.contains("node_modules"), "{listing}");
    assert!(!listing.contains("ignored.ts"), "{listing}");
    let listing = list(json!({"path":"node_modules","maxDepth":3})).await?;
    assert!(listing.contains("pkg"), "{listing}");
    assert!(listing.contains("index.js"), "{listing}");
    Ok(())
}
