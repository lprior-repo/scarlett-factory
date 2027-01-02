use super::*;
use scarlett_runtime::session_runtime::workspace_registration::SnapshotPolicy;

fn initialize_search_checkout(path: &std::path::Path) -> TestResult {
    let output = std::process::Command::new("git")
        .args(["init", "--quiet"])
        .arg(path)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()?;
    assert!(output.status.success(), "{:?}", output.stderr);
    Ok(())
}

#[tokio::test]
async fn registered_workspace_search_tracks_current_nested_files_and_ignores_unsafe_paths()
-> TestResult {
    let fixture = Fixture::for_owner_with_bm25("local", true).await?;
    initialize_search_checkout(&fixture.checkout)?;
    fixture.publish().await?;
    fs::create_dir_all(fixture.checkout.join("src/nested"))?;
    fs::write(
        fixture.checkout.join("src/nested/target.rs"),
        "needle current revision\n",
    )?;
    fs::write(
        fixture.checkout.join("src/.env.local"),
        "needle private env\n",
    )?;
    fs::create_dir_all(fixture.checkout.join(".AWS"))?;
    fs::write(
        fixture.checkout.join(".AWS/credentials"),
        "needle cloud key\n",
    )?;
    fs::write(fixture.checkout.join("id_rsa"), "needle private key\n")?;
    fs::write(
        fixture.checkout.join("server.pem"),
        "needle certificate private key\n",
    )?;
    fs::write(
        fixture.checkout.join(".gitignore"),
        "ignored.txt\nignored-dir/\n",
    )?;
    fs::write(
        fixture.checkout.join("ignored.txt"),
        "needle ignored content\n",
    )?;
    fs::create_dir_all(fixture.checkout.join("ignored-dir"))?;
    fs::write(
        fixture.checkout.join("ignored-dir/ignored.rs"),
        "needle ignored directory content\n",
    )?;
    fs::write(fixture.checkout.join("payload.rs"), b"needle\0binary")?;
    let external = fixture._temp.path().join("external-search-secret");
    fs::write(&external, "needle external symlink target")?;
    std::os::unix::fs::symlink(&external, fixture.checkout.join("external-link.txt"))?;
    let endpoint = format!("{PREFIX}/{}/search?query=needle", fixture.binding.key());
    let (status, first) = fixture.request(Method::GET, &endpoint, None).await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    let results = first["results"]
        .as_array()
        .ok_or("results is not an array")?;
    assert_eq!(results.len(), 1, "{results:?}");
    assert_eq!(results[0]["id"], "src/nested/target.rs");
    assert_eq!(results[0]["content"], "needle current revision\n");
    assert!(!first.to_string().contains("private env"));
    assert!(!first.to_string().contains("cloud key"));
    assert!(!first.to_string().contains("private key"));
    assert!(!first.to_string().contains("certificate private key"));
    assert!(!first.to_string().contains("ignored content"));
    assert!(!first.to_string().contains("binary"));
    assert!(!first.to_string().contains("external symlink target"));

    fs::write(
        fixture.checkout.join("src/nested/target.rs"),
        "updated uniquephrase now\n",
    )?;
    let (status, old) = fixture
        .request(
            Method::GET,
            &format!("{PREFIX}/{}/search?query=needle", fixture.binding.key()),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{old}");
    assert_eq!(old["results"], json!([]));
    let (status, updated) = fixture
        .request(
            Method::GET,
            &format!(
                "{PREFIX}/{}/search?query=uniquephrase",
                fixture.binding.key()
            ),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{updated}");
    assert_eq!(updated["results"][0]["id"], "src/nested/target.rs");
    fs::remove_file(fixture.checkout.join("src/nested/target.rs"))?;
    let (status, deleted) = fixture
        .request(
            Method::GET,
            &format!(
                "{PREFIX}/{}/search?query=uniquephrase",
                fixture.binding.key()
            ),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{deleted}");
    assert_eq!(deleted["results"], json!([]));
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_index_replaces_searchable_content_without_writing_a_file() -> TestResult
{
    let fixture = Fixture::for_owner_with_bm25("local", true).await?;
    publish_search_checkout(&fixture, SnapshotPolicy::Editable([7; 32]), None).await?;
    let key = fixture.binding.key();
    let path = "virtual/review.md";
    for content in ["originalreviewtext", "replacementreviewtext"] {
        let (status, body) = fixture
            .send(
                Method::POST,
                &format!("/{key}/index"),
                Some(json!({"path":path,"content":content})),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body, json!({"success":true,"path":path}));
        let (status, body) = fixture
            .send(Method::GET, &format!("/{key}/search?query={content}"), None)
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["results"][0]["id"], path);
        assert_eq!(body["results"][0]["content"], content);
    }
    let (status, body) = fixture
        .send(
            Method::GET,
            &format!("/{key}/search?query=originalreviewtext"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"], json!([]));
    assert!(!fixture.checkout.join(path).exists());
    fs::write(fixture.checkout.join("review.md"), "physicalreviewtext")?;
    let (status, body) = fixture
        .send(
            Method::POST,
            &format!("/{key}/index"),
            Some(json!({"path":"review.md","content":"virtualoverridesphysical"})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    for _ in 0..2 {
        for (query, expected) in [("physicalreviewtext", 0), ("virtualoverridesphysical", 1)] {
            let (status, body) = fixture
                .send(Method::GET, &format!("/{key}/search?query={query}"), None)
                .await?;
            assert_eq!(status, StatusCode::OK, "{body}");
            assert_eq!(body["results"].as_array().map_or(0, Vec::len), expected);
        }
    }
    fs::write(fixture.checkout.join("review.md"), "changedphysicaltext")?;
    let (status, body) = fixture
        .send(
            Method::GET,
            &format!("/{key}/search?query=virtualoverridesphysical"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"][0]["content"], "virtualoverridesphysical");
    let (status, body) = fixture
        .send(
            Method::GET,
            &format!("/{key}/search?query=changedphysicaltext"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"], json!([]));
    let (status, body) = fixture
        .send(Method::GET, &format!("/{key}/fs/read?path=review.md"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["content"], "changedphysicaltext");
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_index_preserves_search_after_rejected_overflow() -> TestResult {
    let fixture = Fixture::for_owner_with_bm25("local", true).await?;
    publish_search_checkout(&fixture, SnapshotPolicy::Editable([7; 32]), None).await?;
    let key = fixture.binding.key();
    fs::write(fixture.checkout.join("physical.txt"), "physicalsearchtext")?;
    let (status, body) = fixture
        .send(
            Method::POST,
            &format!("/{key}/index"),
            Some(json!({"path":"virtual.txt","content":"virtualsearchtext"})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = fixture
        .send(
            Method::POST,
            &format!("/{key}/index"),
            Some(json!({"path":"overflow.txt","content":"x".repeat(3 * 1024 * 1024 + 1)})),
        )
        .await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    for (query, expected) in [
        ("physicalsearchtext", "physical.txt"),
        ("virtualsearchtext", "virtual.txt"),
    ] {
        let (status, body) = fixture
            .send(Method::GET, &format!("/{key}/search?query={query}"), None)
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["results"][0]["id"], expected, "{body}");
    }
    Ok(())
}

async fn publish_readonly_checkout(fixture: &Fixture, revision: &str) -> TestResult<String> {
    publish_search_checkout(fixture, SnapshotPolicy::Pinned([7; 32]), Some(revision)).await
}

async fn publish_search_checkout(
    fixture: &Fixture,
    policy: SnapshotPolicy,
    revision: Option<&str>,
) -> TestResult<String> {
    let mut binding = fixture.binding.clone();
    binding.pinned_revision = revision.map(str::to_owned);
    fs::remove_dir_all(&fixture.checkout)?;
    let source = fixture._temp.path().join("readonly-source");
    fs::create_dir_all(&source)?;
    initialize_search_checkout(&source)?;
    fs::write(source.join("readonly.txt"), "readonlyphysicaltext\n")?;
    let key = binding.key();
    fixture
        .sessions
        .materialize_checkout(
            &fixture.pool,
            &["github"],
            fixture.live.id(),
            binding,
            policy,
            move |target, _lock| copy_tree(&source, target).map_err(|error| error.to_string()),
        )
        .await?;
    Ok(key)
}

fn copy_tree(source: &std::path::Path, target: &std::path::Path) -> std::io::Result<()> {
    fs::create_dir_all(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            fs::copy(from, to)?;
        }
    }
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_index_rejects_readonly_writes() -> TestResult {
    let fixture = Fixture::for_owner_with_bm25("local", true).await?;
    let key =
        publish_readonly_checkout(&fixture, "0123456789abcdef0123456789abcdef01234567").await?;
    let entry = fixture
        .sessions
        .registered_workspace(&key, &WorkspaceScope::of(&fixture.binding))
        .ok_or("checkout not registered")?;
    assert!(!entry.can_write("local"));
    let content = "readonlyindexmustnotchange";
    let (status, body) = fixture
        .send(
            Method::POST,
            &format!("/{key}/index"),
            Some(json!({"path":"virtual.txt","content":content})),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = fixture
        .send(
            Method::GET,
            &format!("/{key}/search?query=readonlyphysicaltext"),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"][0]["id"], "readonly.txt");
    let (status, body) = fixture
        .send(Method::GET, &format!("/{key}/search?query={content}"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"], json!([]));
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_index_rejects_filtered_paths() -> TestResult {
    let fixture = Fixture::for_owner_with_bm25("local", true).await?;
    initialize_search_checkout(&fixture.checkout)?;
    fixture.publish().await?;
    let key = fixture.binding.key();
    let content = "filteredindexmustnotpersist";
    let (status, body) = fixture
        .send(
            Method::POST,
            &format!("/{key}/index"),
            Some(json!({"path":"private/.env.local","content":content})),
        )
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    let (status, body) = fixture
        .send(Method::GET, &format!("/{key}/search?query={content}"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"], json!([]));
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_list_rejects_unconfigured_workspace() -> TestResult {
    let fixture = Fixture::new().await?;
    let (status, body) = fixture
        .send(Method::GET, "/nonexistent/fs/list?path=.", None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["error"], "No workspace filesystem configured");
    Ok(())
}

#[tokio::test]
async fn mounted_workspace_search_rejects_unconfigured_search() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    let (status, body) = fixture
        .send(Method::GET, &format!("/{KEY}/search?query=needle"), None)
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Workspace does not have search configured");
    Ok(())
}

#[tokio::test]
async fn registered_workspace_search_enforces_limits_mode_and_owner_scope() -> TestResult {
    let fixture = Fixture::for_owner_with_bm25("local", true).await?;
    initialize_search_checkout(&fixture.checkout)?;
    fixture.publish().await?;
    fs::write(
        fixture.checkout.join("source.rs"),
        "needle searchable content",
    )?;
    fs::write(
        fixture.checkout.join("large.rs"),
        vec![b'x'; 4 * 1024 * 1024 + 1],
    )?;
    let base = format!("{PREFIX}/{}/search", fixture.binding.key());
    let (status, limited) = fixture
        .request(Method::GET, &format!("{base}?query=absent"), None)
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{limited}");
    assert_eq!(limited["error"], "Workspace search resource limit exceeded");
    fs::remove_file(fixture.checkout.join("large.rs"))?;
    let (status, zero_top_k) = fixture
        .request(Method::GET, &format!("{base}?query=needle&topK=0"), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{zero_top_k}");
    assert_eq!(zero_top_k["results"], json!([]));
    for mode in ["vector", "hybrid"] {
        let (status, unsupported) = fixture
            .request(
                Method::GET,
                &format!("{base}?query=needle&mode={mode}"),
                None,
            )
            .await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{unsupported}");
    }
    sqlx::query("UPDATE source_control_sessions SET user_id = 'other-owner' WHERE id = $1::uuid")
        .bind(fixture.binding.row_id.to_string())
        .execute(&fixture.pool)
        .await?;
    let (status, denied) = fixture
        .request(Method::GET, &format!("{base}?query=needle"), None)
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{denied}");
    assert_eq!(denied["error"], "Workspace not found");
    Ok(())
}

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
async fn direct_workspace_literal_search_treats_metacharacters_as_text() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    fs::write(fixture.checkout.join("literal.rs"), "call(a.b)\ncall(axb)\n")?;
    let path = format!("/api/tools/search_content/execute?workspaceId={}", fixture.binding.key());
    let (status, results) = fixture.request(Method::POST, &path, Some(json!({"data":{"pattern":"a.b","path":"literal.rs","literal":true}}))).await?;
    assert_eq!(status, StatusCode::OK, "{results}");
    assert_eq!(results, "1 match across 1 file\n---\nliteral.rs:1:6: call(a.b)");
    Ok(())
}

#[tokio::test]
async fn direct_workspace_structural_search_ignores_formatting_and_comments() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    fs::write(fixture.checkout.join("structure.rs"), "fn retry() { /* ignore */ settle(); }\nfn other() { reserve(); }\n")?;
    let path = format!("/api/tools/search_content/execute?workspaceId={}", fixture.binding.key());
    let (status, results) = fixture.request(Method::POST, &path, Some(json!({"data":{"pattern":"fn retry(){settle();}","path":"structure.rs","structural":true}}))).await?;
    assert_eq!(status, StatusCode::OK, "{results}");
    assert_eq!(results, "1 match across 1 file\n---\nstructure.rs: fn retry(){settle();}");
    Ok(())
}

#[tokio::test]
async fn direct_workspace_symbol_search_finds_declarations_not_mentions() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    fs::write(fixture.checkout.join("symbols.rs"), "fn settle() {}\nfn caller() { settle(); }\n")?;
    fs::write(fixture.checkout.join("mentions.rs"), "fn caller() { settle(); }\n")?;
    let path = format!("/api/tools/search_content/execute?workspaceId={}", fixture.binding.key());
    let (status, results) = fixture.request(Method::POST, &path, Some(json!({"data":{"pattern":"settle","symbol":true}}))).await?;
    assert_eq!(status, StatusCode::OK, "{results}");
    assert_eq!(results, "1 match across 1 file\n---\nsymbols.rs: settle");
    Ok(())
}

#[tokio::test]
async fn decision_agent_and_workspace_share_explained_retry_evidence() -> TestResult {
    let fixture = Fixture::new().await?;
    initialize_search_checkout(&fixture.checkout)?;
    fs::write(fixture.checkout.join("retry.rs"), "fn retry() { reserve(); settle(); client.publish(); recover(); }\n")?;
    fs::write(fixture.checkout.join("ledger.rs"), "fn reserve() {}\nfn settle() { assert!(posted()); }\nfn recover() {}\n")?;
    fs::write(fixture.checkout.join("cases.rs"), "#[test]\nfn idempotent() { retry(); }\n")?;
    for args in [vec!["add", "retry.rs", "ledger.rs", "cases.rs"], vec!["commit", "-q", "-m", "Guard replay transitions"]] {
        let output = std::process::Command::new("git").current_dir(&fixture.checkout)
            .env("GIT_CONFIG_NOSYSTEM", "1").env("GIT_CONFIG_GLOBAL", "/dev/null")
            .args(["-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "-c", "core.hooksPath=/dev/null"])
            .args(args).output()?;
        assert!(output.status.success(), "{:?}", output.stderr);
    }
    fs::write(fixture.checkout.join("cases.rs"), "#[test]\nfn idempotent() { retry(); retry(); }\n")?;
    fixture.publish().await?;
    let suffix = format!("/tools/search_content/execute?workspaceId={}", fixture.binding.key());
    let query = json!({"data":{"pattern":"retry","decisionPackage":true,"structuralPattern":"fn retry(){reserve();settle();client.publish();recover();}","contextBytes":16384}});
    let (status, web) = fixture.request(Method::POST, &format!("/api{suffix}"), Some(query.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{web}");
    let (status, agent) = fixture.request(Method::POST, &format!("/api/agents/code-agent{suffix}"), Some(query)).await?;
    assert_eq!(status, StatusCode::OK, "{agent}");
    assert_eq!(agent, web);
    let matches = agent["matches"].as_array().ok_or("missing ranked matches")?;
    let retry = matches.iter().find(|row| row["source"] == "retry.rs").ok_or("retry missing")?;
    for kind in ["literal", "symbol", "structural"] {
        assert!(retry["kinds"].as_array().is_some_and(|kinds| kinds.contains(&json!(kind))));
    }
    for kind in ["reservation", "settlement", "external write", "recovery"] {
        assert!(retry["edges"]["effects"].to_string().contains(kind));
    }
    assert!(retry["edges"]["unresolved"].to_string().contains("unknown: retry.rs:1 publish"));
    assert!(retry["edges"]["callers"].to_string().contains("idempotent"));
    assert!(retry["edges"]["tests"].to_string().contains("cases.rs:2"));
    assert!(agent["results"]["dependency"].as_str().is_some_and(|paths| paths.contains("ledger.rs:2")));
    assert!(matches.iter().any(|row| row["edges"]["invariants"].to_string().contains("posted")));
    assert!(matches.iter().all(|row| row["reason"].as_str().is_some_and(|s| !s.is_empty())));
    assert_eq!(agent["history"][0]["excerpt"], "Guard replay transitions");
    assert!(agent["workingDiff"]["excerpt"].as_str().is_some_and(|patch| patch.contains("retry(); retry();")));
    assert!(serde_json::to_vec(&agent)?.len() <= 16384);
    Ok(())
}

#[tokio::test]
async fn decision_pins_required_files_pages_snapshots_and_rechecks_access() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    let original = format!("{}retained evidence", "context line\n".repeat(500));
    fs::write(fixture.checkout.join("rule.md"), &original)?;
    fs::write(fixture.checkout.join("work.rs"), "fn change_it() {}\n")?;
    fs::write(fixture.checkout.join(".gitignore"), "ignored.rs\n")?;
    fs::write(fixture.checkout.join("ignored.rs"), "fn change_it() {}\n")?;
    let path = format!("/api/tools/search_content/execute?workspaceId={}", fixture.binding.key());
    let query = json!({"data":{"decisionPackage":true,"pattern":"change_it","mandatoryPaths":["rule.md"],
        "contextBytes":4096,"minGain":100,"observations":[{"callId":"read-1","tool":"view","arguments":"rule.md","result":original}]}});
    let (status, response) = fixture.request(Method::POST, &path, Some(query.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{response}");
    assert_eq!(response["matches"][0]["source"], "rule.md");
    assert_eq!(response["matches"][0]["mandatory"], true);
    assert_eq!(response["context"]["missedEvidence"], 1);
    assert_eq!(response["observations"][0]["callId"], "read-1");
    let digest = response["matches"][0]["evidenceRef"].as_str().ok_or("reference absent")?;
    assert_eq!(response["observations"][0]["result"]["evidenceRef"], digest);
    assert!(!response.to_string().contains("retained evidence"));
    assert!(serde_json::to_vec(&response)?.len() <= 4096);
    let (status, _) = fixture.request(Method::POST, &path, Some(query)).await?;
    assert_eq!(status, StatusCode::OK);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM public.scarlett_search_evidence WHERE org_id='local' AND project_id=$1::uuid AND workspace_id=$2 AND user_id='local' AND digest=$3")
        .bind(PROJECT).bind(fixture.binding.key()).bind(digest).fetch_one(&fixture.pool).await?;
    assert_eq!(count, 1);
    fs::write(fixture.checkout.join("rule.md"), "replacement")?;
    let page = |offset: usize| json!({"data":{"pattern":"change_it","decisionPackage":true,"evidenceRef":digest,"offset":offset}});
    let (status, first) = fixture.request(Method::POST, &path, Some(page(0))).await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    assert_eq!(first["nextOffset"], 4096);
    let (status, last) = fixture.request(Method::POST, &path, Some(page(4096))).await?;
    assert_eq!(status, StatusCode::OK, "{last}");
    assert_eq!(format!("{}{}", first["content"].as_str().ok_or("missing first page")?, last["content"].as_str().ok_or("missing last page")?), original);
    let (status, denied) = fixture.request_project(Method::POST, &path, Some(page(4096)), OTHER_PROJECT).await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{denied}");
    assert!(!denied.to_string().contains("retained evidence"));
    for required in ["ignored.rs", "missing.rs", "client_secret.json"] {
        let (status, body) = fixture.request(Method::POST, &path, Some(json!({"data":{"pattern":"change_it","decisionPackage":true,"mandatoryPaths":[required]}}))).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    }
    Ok(())
}

#[tokio::test]
async fn decision_falls_back_after_bad_prediction_and_refuses_to_drop_required_context() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    fs::write(fixture.checkout.join("retry.rs"), "fn retry() {}\n")?;
    let url = format!("/api/tools/search_content/execute?workspaceId={}", fixture.binding.key());
    let search = json!({"data":{"pattern":"retry","decisionPackage":true}});
    let (status, package) = fixture.request(Method::POST, &url, Some(search.clone())).await?;
    assert_eq!(status, StatusCode::OK, "{package}");
    let feedback = json!({"data":{"pattern":"retry","decisionPackage":true,"feedback":{"decisionId":package["decisionId"],"realizedGain":0,"missedEvidence":1}}});
    let (status, result) = fixture.request(Method::POST, &url, Some(feedback)).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["error"], -98);
    let (status, fallback) = fixture.request(Method::POST, &url, Some(search)).await?;
    assert_eq!(status, StatusCode::OK, "{fallback}");
    assert_eq!(fallback["context"]["ordering"], "deterministic");
    let too_large = json!({"data":{"pattern":"retry","decisionPackage":true,"contextBytes":2048,"contract":"x".repeat(1900),"mandatoryPaths":["retry.rs"]}});
    let (status, body) = fixture.request(Method::POST, &url, Some(too_large)).await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert!(body.get("matches").is_none());
    Ok(())
}

#[tokio::test]
async fn decision_search_combines_workspace_evidence_and_reports_unavailable_sources() -> TestResult {
    let fixture = Fixture::new().await?;
    fixture.publish().await?;
    fs::write(fixture.checkout.join("decision.rs"), "fn settle() { reserve(); }\n")?;
    let path = format!("/api/tools/search_content/execute?workspaceId={}", fixture.binding.key());
    let (status, result) = fixture.request(Method::POST, &path, Some(json!({"data":{
        "pattern":"reserve", "decisionPackage":true,
        "structuralPattern":"fn settle(){reserve();}", "symbolName":"settle"
    }}))).await?;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert!(result["results"]["literal"].as_str().is_some_and(|s| s.contains("decision.rs:1")));
    assert!(result["results"]["structural"].as_str().is_some_and(|s| s.contains("decision.rs")));
    assert!(result["results"]["symbol"].as_str().is_some_and(|s| s.contains("decision.rs")));
    assert!(result["unavailable"].as_array().is_some_and(|v| v.contains(&json!("resolved_symbols"))));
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
