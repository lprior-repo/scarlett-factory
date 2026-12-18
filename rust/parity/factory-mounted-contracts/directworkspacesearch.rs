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
        ("src/nested/payload.bin", "needle hidden in a binary payload\n"),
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
    assert_eq!(results, "0 matches across 0 files (1 file skipped: unsupported extension)\n---");
    Ok(())
}
