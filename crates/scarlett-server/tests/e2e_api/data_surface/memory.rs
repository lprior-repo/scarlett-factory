use serde_json::json;

use crate::e2e_support::{Call, Caller, Stack};

use super::expect;

async fn create_thread(stack: &Stack, caller: &Caller, thread: &str, title: &str) -> anyhow::Result<Call> {
    stack
        .post(
            caller,
            "/api/memory/threads?agentId=code-agent",
            &json!({"threadId":thread,"resourceId":"surface-resource","title":title}),
        )
        .await
}

async fn save_message(stack: &Stack, caller: &Caller, thread: &str, message: &str, text: &str) -> anyhow::Result<()> {
    let saved = stack
        .post(
            caller,
            "/api/memory/save-messages?agentId=code-agent",
            &json!({"messages":[{
                "id":message,
                "threadId":thread,
                "resourceId":"surface-resource",
                "role":"user",
                "content":text
            }]}),
        )
        .await?;
    expect(&saved, 200, "save message")?;
    anyhow::ensure!(saved.json["messages"][0]["id"] == message, "{}", saved.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn memory_threads_messages_status_config_and_scope() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("surface-memory").await?;
    let other = stack.project("surface-memory-other").await?;
    let owner = Caller::project(project);
    let stranger = Caller::project(other);

    expect(
        &stack.get(&Caller::local(), "/api/memory/threads").await?,
        400,
        "memory requires a project",
    )?;
    expect(
        &stack.get(&owner, "/api/memory/status").await?,
        400,
        "status requires an agent",
    )?;
    let status = stack.get(&owner, "/api/memory/status?agentId=code-agent").await?;
    expect(&status, 200, "memory status")?;
    anyhow::ensure!(status.json["result"] == true, "{}", status.text);
    let network_status = stack.get(&owner, "/api/memory/network/status?agentId=code-agent").await?;
    expect(&network_status, 200, "network memory status")?;
    anyhow::ensure!(network_status.json["result"] == true, "{}", network_status.text);

    let config = stack.get(&owner, "/api/memory/config?agentId=code-agent").await?;
    expect(&config, 200, "memory config")?;
    anyhow::ensure!(config.json["config"] == json!(null), "{}", config.text);
    expect(
        &stack.get(&owner, "/api/memory/config?agentId=missing-agent").await?,
        404,
        "unknown agent config",
    )?;

    let empty = stack.get(&owner, "/api/memory/threads").await?;
    expect(&empty, 200, "list empty threads")?;
    anyhow::ensure!(empty.json["total"] == 0 && empty.json["threads"] == json!([]), "{}", empty.text);

    let created = create_thread(&stack, &owner, "surface-thread", "Surface thread").await?;
    expect(&created, 200, "create thread")?;
    anyhow::ensure!(
        created.json["id"] == "surface-thread"
            && created.json["resourceId"] == "surface-resource"
            && created.json["title"] == "Surface thread",
        "thread did not round trip: {}",
        created.text
    );
    expect(
        &create_thread(&stack, &owner, "surface-thread", "duplicate").await?,
        500,
        "duplicate thread id",
    )?;
    expect(
        &stack.post(&owner, "/api/memory/threads", &json!({"resourceId":"surface-resource"})).await?,
        400,
        "create thread without agent",
    )?;
    expect(
        &stack.post(&owner, "/api/memory/threads?agentId=missing-agent", &json!({"resourceId":"surface-resource"})).await?,
        404,
        "create thread with unknown agent",
    )?;

    let threads = stack.get(&owner, "/api/memory/threads").await?;
    expect(&threads, 200, "list threads")?;
    anyhow::ensure!(threads.json["total"] == 1, "{}", threads.text);
    anyhow::ensure!(
        threads.json["threads"][0]["id"] == "surface-thread" && threads.json["threads"][0]["title"] == "Surface thread",
        "listed thread mismatch: {}",
        threads.text
    );
    let network_threads = stack.get(&owner, "/api/memory/network/threads").await?;
    expect(&network_threads, 200, "list network threads")?;
    anyhow::ensure!(network_threads.json["total"] == 1, "{}", network_threads.text);

    let read = stack.get(&owner, "/api/memory/threads/surface-thread").await?;
    expect(&read, 200, "get thread")?;
    anyhow::ensure!(read.json["id"] == "surface-thread" && read.json["title"] == "Surface thread", "{}", read.text);
    let network_read = stack.get(&owner, "/api/memory/network/threads/surface-thread").await?;
    expect(&network_read, 200, "get network thread")?;
    anyhow::ensure!(network_read.json["id"] == "surface-thread", "{}", network_read.text);
    expect(
        &stack.get(&stranger, "/api/memory/threads/surface-thread").await?,
        404,
        "other project thread",
    )?;
    expect(
        &stack.get(&owner, "/api/memory/threads/missing-thread").await?,
        404,
        "missing thread",
    )?;

    save_message(&stack, &owner, "surface-thread", "surface-message-1", "first surface message").await?;
    save_message(&stack, &owner, "surface-thread", "surface-message-2", "second surface message").await?;
    let messages = stack.get(&owner, "/api/memory/threads/surface-thread/messages").await?;
    expect(&messages, 200, "list messages")?;
    anyhow::ensure!(messages.json["total"] == 2, "{}", messages.text);
    anyhow::ensure!(
        messages.json["messages"][0]["id"] == "surface-message-1"
            && messages.json["messages"][0]["content"] == "first surface message"
            && messages.json["messages"][1]["id"] == "surface-message-2",
        "messages did not round trip: {}",
        messages.text
    );
    let network_messages = stack.get(&owner, "/api/memory/network/threads/surface-thread/messages").await?;
    expect(&network_messages, 200, "list network messages")?;
    anyhow::ensure!(network_messages.json["total"] == 2, "{}", network_messages.text);
    expect(
        &stack.get(&stranger, "/api/memory/threads/surface-thread/messages").await?,
        404,
        "other project messages",
    )?;
    expect(
        &stack.get(&owner, "/api/memory/threads/missing-thread/messages").await?,
        404,
        "missing thread messages",
    )?;

    let updated = stack
        .call(
            &owner,
            "PATCH",
            "/api/memory/threads/surface-thread?agentId=code-agent",
            Some(&json!({"title":"Renamed surface thread"})),
        )
        .await?;
    expect(&updated, 200, "update thread")?;
    anyhow::ensure!(updated.json["title"] == "Renamed surface thread", "{}", updated.text);
    let reread = stack.get(&owner, "/api/memory/threads/surface-thread").await?;
    expect(&reread, 200, "reread updated thread")?;
    anyhow::ensure!(reread.json["title"] == "Renamed surface thread", "update did not persist: {}", reread.text);
    expect(
        &stack.call(&stranger, "PATCH", "/api/memory/threads/surface-thread?agentId=code-agent", Some(&json!({"title":"intruder"}))).await?,
        404,
        "other project update",
    )?;

    let search = stack
        .get(&owner, "/api/memory/search?agentId=code-agent&resourceId=surface-resource&searchQuery=surface")
        .await?;
    expect(&search, 200, "search memory")?;
    anyhow::ensure!(search.json["count"] == 2, "search missed saved messages: {}", search.text);
    anyhow::ensure!(
        search.json["results"].as_array().is_some_and(|results| results.iter().any(|result| {
            result["id"] == "surface-message-1" && result["threadId"] == "surface-thread" && result["content"] == "first surface message"
        })),
        "search result mismatch: {}",
        search.text
    );
    expect(
        &stack.get(&owner, "/api/memory/search?agentId=code-agent&resourceId=surface-resource").await?,
        400,
        "search requires a query",
    )?;
    expect(
        &stack.get(&owner, "/api/memory/search?agentId=missing-agent&resourceId=surface-resource&searchQuery=surface").await?,
        404,
        "search with unknown agent",
    )?;

    let observations = stack
        .get(&owner, "/api/memory/observational-memory?agentId=code-agent&resourceId=surface-resource")
        .await?;
    expect(&observations, 200, "get observational memory")?;
    anyhow::ensure!(observations.json["record"] == json!(null), "{}", observations.text);
    expect(
        &stack.get(&owner, "/api/memory/observational-memory?resourceId=surface-resource").await?,
        400,
        "observations require an agent",
    )?;
    expect(
        &stack.get(&owner, "/api/memory/observational-memory?agentId=workflow-builder&resourceId=surface-resource").await?,
        400,
        "observations disabled for agent",
    )?;
    let buffer = stack
        .post(
            &owner,
            "/api/memory/observational-memory/buffer-status",
            &json!({"agentId":"code-agent","resourceId":"surface-resource","threadId":"surface-thread"}),
        )
        .await?;
    expect(&buffer, 200, "observation buffer status")?;
    anyhow::ensure!(buffer.json["record"] == json!(null), "{}", buffer.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn memory_network_mutations_clone_transfer_and_message_delete() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let owner = Caller::project(stack.project("surface-memory-mutations").await?);
    let created = stack
        .post(
            &owner,
            "/api/memory/network/threads",
            &json!({"threadId":"surface-network-thread","resourceId":"surface-old-resource","title":"Network thread"}),
        )
        .await?;
    expect(&created, 200, "network create thread")?;
    anyhow::ensure!(created.json["id"] == "surface-network-thread", "{}", created.text);
    let saved = stack
        .post(
            &owner,
            "/api/memory/network/save-messages",
            &json!({"messages":[
                {"id":"surface-delete-message","threadId":"surface-network-thread","resourceId":"surface-old-resource","role":"user","content":"delete me"},
                {"id":"surface-keep-message","threadId":"surface-network-thread","resourceId":"surface-old-resource","role":"user","content":"keep me"}
            ]}),
        )
        .await?;
    expect(&saved, 200, "network save messages")?;
    let deleted = stack
        .post(
            &owner,
            "/api/memory/network/messages/delete",
            &json!({"messageIds":["surface-delete-message"]}),
        )
        .await?;
    expect(&deleted, 200, "network delete messages")?;
    let messages = stack.get(&owner, "/api/memory/network/threads/surface-network-thread/messages").await?;
    expect(&messages, 200, "messages after delete")?;
    anyhow::ensure!(messages.json["total"] == 1 && messages.json["messages"][0]["id"] == "surface-keep-message", "message delete did not persist: {}", messages.text);

    let cloned = stack
        .post(
            &owner,
            "/api/memory/threads/surface-network-thread/clone?agentId=code-agent",
            &json!({"newThreadId":"surface-clone-thread","title":"Surface clone"}),
        )
        .await?;
    expect(&cloned, 200, "clone thread")?;
    anyhow::ensure!(
        cloned.json["thread"]["id"] == "surface-clone-thread"
            && cloned.json["thread"]["title"] == "Surface clone"
            && cloned.json["clonedMessages"].as_array().is_some_and(|messages| messages.len() == 1),
        "clone response mismatch: {}",
        cloned.text
    );
    let clone_read = stack.get(&owner, "/api/memory/threads/surface-clone-thread/messages").await?;
    expect(&clone_read, 200, "read cloned messages")?;
    anyhow::ensure!(clone_read.json["total"] == 1 && clone_read.json["messages"][0]["content"] == "keep me", "clone did not persist messages: {}", clone_read.text);

    let transferred = stack
        .post(
            &owner,
            "/api/memory/threads/surface-clone-thread/transfer",
            &json!({"resourceId":"surface-new-resource"}),
        )
        .await?;
    expect(&transferred, 200, "transfer thread")?;
    anyhow::ensure!(transferred.json["resourceId"] == "surface-new-resource", "{}", transferred.text);
    let transferred_read = stack.get(&owner, "/api/memory/threads/surface-clone-thread").await?;
    expect(&transferred_read, 200, "read transferred thread")?;
    anyhow::ensure!(transferred_read.json["resourceId"] == "surface-new-resource", "transfer did not persist: {}", transferred_read.text);
    let transferred_messages = stack.get(&owner, "/api/memory/threads/surface-clone-thread/messages").await?;
    expect(&transferred_messages, 200, "read transferred messages")?;
    anyhow::ensure!(transferred_messages.json["messages"][0]["resourceId"] == "surface-new-resource", "messages did not transfer: {}", transferred_messages.text);
    expect(
        &stack.post(&owner, "/api/memory/threads/surface-clone-thread/transfer", &json!({})).await?,
        400,
        "transfer requires resourceId",
    )?;
    expect(
        &stack.post(&owner, "/api/memory/threads/missing-thread/clone?agentId=code-agent", &json!({})).await?,
        404,
        "clone missing thread",
    )?;

    let renamed = stack
        .call(
            &owner,
            "PATCH",
            "/api/memory/network/threads/surface-network-thread?agentId=code-agent",
            Some(&json!({"title":"Network renamed"})),
        )
        .await?;
    expect(&renamed, 200, "network update thread")?;
    let network_read = stack.get(&owner, "/api/memory/network/threads/surface-network-thread").await?;
    expect(&network_read, 200, "network read after update")?;
    anyhow::ensure!(network_read.json["title"] == "Network renamed", "network update did not persist: {}", network_read.text);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes and disposable loopback SCARLETT_PG_TEST_URL"]
async fn memory_branches_lineage_working_memory_and_deletes() -> anyhow::Result<()> {
    let stack = Stack::start().await?;
    let project = stack.project("surface-memory-branch").await?;
    let other = stack.project("surface-memory-branch-other").await?;
    let owner = Caller::project(project);
    let stranger = Caller::project(other);
    let created = create_thread(&stack, &owner, "surface-parent", "Surface parent").await?;
    expect(&created, 200, "create parent thread")?;
    save_message(&stack, &owner, "surface-parent", "surface-branch-message-1", "branch point message").await?;
    save_message(&stack, &owner, "surface-parent", "surface-branch-message-2", "later message").await?;

    let branched = stack
        .post(
            &owner,
            "/api/memory/threads/surface-parent/branch",
            &json!({"branchPointMessageId":"surface-branch-message-1","title":"Surface branch"}),
        )
        .await?;
    expect(&branched, 200, "branch thread")?;
    anyhow::ensure!(
        branched.json["branch"]["parentThreadId"] == "surface-parent"
            && branched.json["branch"]["branchPointMessageId"] == "surface-branch-message-1"
            && branched.json["thread"]["title"] == "Surface branch",
        "branch response mismatch: {}",
        branched.text
    );
    let branch_id = branched.json["thread"]["id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("no branch id in {}", branched.text))?
        .to_owned();
    let branch_path = format!("/api/memory/threads/{branch_id}");

    let parent = stack.get(&owner, &format!("{branch_path}/parent")).await?;
    expect(&parent, 200, "get parent thread")?;
    anyhow::ensure!(parent.json["id"] == "surface-parent", "wrong parent: {}", parent.text);
    let root_parent = stack.get(&owner, "/api/memory/threads/surface-parent/parent").await?;
    expect(&root_parent, 200, "get root parent")?;
    anyhow::ensure!(root_parent.json == json!(null), "root has a parent: {}", root_parent.text);

    let history = stack.get(&owner, &format!("{branch_path}/branch-history?agentId=code-agent")).await?;
    expect(&history, 200, "get branch history")?;
    anyhow::ensure!(history.json["history"].as_array().is_some_and(|history| history.len() == 2), "{}", history.text);
    anyhow::ensure!(
        history.json["history"][0]["thread"]["id"] == branch_id
            && history.json["history"][1]["thread"]["id"] == "surface-parent",
        "branch history order mismatch: {}",
        history.text
    );
    let branches = stack.get(&owner, "/api/memory/threads/surface-parent/branches").await?;
    expect(&branches, 200, "list branches")?;
    anyhow::ensure!(branches.json["total"] == 1, "{}", branches.text);
    anyhow::ensure!(
        branches.json["branches"][0]["thread"]["id"] == branch_id
            && branches.json["branches"][0]["branch"]["parentThreadId"] == "surface-parent",
        "branch list mismatch: {}",
        branches.text
    );
    expect(
        &stack.get(&stranger, &format!("{branch_path}/parent")).await?,
        404,
        "other project parent",
    )?;
    expect(
        &stack.get(&stranger, "/api/memory/threads/surface-parent/branches").await?,
        404,
        "other project branches",
    )?;

    let branch_messages = stack.get(&owner, &format!("{branch_path}/messages")).await?;
    expect(&branch_messages, 200, "branch messages")?;
    anyhow::ensure!(branch_messages.json["total"] == 1, "branch copied wrong prefix: {}", branch_messages.text);
    anyhow::ensure!(branch_messages.json["messages"][0]["id"] == "surface-branch-message-1", "{}", branch_messages.text);

    let memory_config = json!({"workingMemory":{"enabled":true,"scope":"thread"}});
    let config_query = format!(
        "agentId=code-agent&memoryConfig={}",
        url::form_urlencoded::byte_serialize(memory_config.to_string().as_bytes()).collect::<String>()
    );
    let updated = stack
        .post(
            &owner,
            &format!("{branch_path}/working-memory?{config_query}"),
            &json!({"workingMemory":"branch notes","memoryConfig":memory_config}),
        )
        .await?;
    expect(&updated, 200, "update working memory")?;
    anyhow::ensure!(updated.json["success"] == true, "{}", updated.text);
    let working = stack.get(&owner, &format!("{branch_path}/working-memory?agentId=code-agent&resourceId=surface-resource&{config_query}")).await?;
    expect(&working, 200, "get thread working memory")?;
    anyhow::ensure!(
        working.json["workingMemory"] == "branch notes" && working.json["source"] == "thread" && working.json["threadExists"] == true,
        "working memory did not round trip: {}",
        working.text
    );
    let resource_working = stack
        .get(&owner, "/api/memory/working-memory?agentId=code-agent&resourceId=surface-resource")
        .await?;
    expect(&resource_working, 200, "get resource working memory")?;
    anyhow::ensure!(resource_working.json["workingMemory"] == json!(null), "{}", resource_working.text);
    let default_working = stack
        .post(
            &owner,
            "/api/memory/working-memory?agentId=code-agent&resourceId=surface-resource",
            &json!({"workingMemory":"resource notes"}),
        )
        .await?;
    expect(&default_working, 400, "resource working memory needs config")?;
    expect(
        &stack.get(&owner, "/api/memory/working-memory?agentId=code-agent").await?,
        400,
        "resource working memory requires resourceId",
    )?;

    expect(
        &stack.get(&owner, "/api/memory/threads/never-existed/branch-history?agentId=code-agent").await?,
        404,
        "missing branch history",
    )?;
    expect(
        &stack.get(&owner, "/api/memory/threads/never-existed/working-memory?agentId=code-agent&resourceId=surface-resource").await?,
        200,
        "missing thread working memory",
    )?;
    let deleted_branch = stack
        .delete(&owner, &format!("{branch_path}?agentId=code-agent"))
        .await?;
    expect(&deleted_branch, 200, "delete branch thread")?;
    anyhow::ensure!(deleted_branch.json["result"] == "Thread deleted", "{}", deleted_branch.text);
    expect(&stack.get(&owner, &branch_path).await?, 404, "deleted branch")?;
    let branches_after = stack.get(&owner, "/api/memory/threads/surface-parent/branches").await?;
    expect(&branches_after, 200, "branches after delete")?;
    anyhow::ensure!(branches_after.json["total"] == 0, "{}", branches_after.text);

    expect(
        &stack.delete(&stranger, "/api/memory/threads/surface-parent?agentId=code-agent").await?,
        404,
        "other project delete",
    )?;
    let network_deleted = stack
        .delete(&owner, "/api/memory/network/threads/surface-parent?agentId=code-agent")
        .await?;
    expect(&network_deleted, 200, "delete network thread")?;
    anyhow::ensure!(network_deleted.json["result"] == "Thread deleted", "{}", network_deleted.text);
    expect(
        &stack.get(&owner, "/api/memory/threads/surface-parent").await?,
        404,
        "deleted parent",
    )?;
    expect(
        &stack.delete(&owner, "/api/memory/threads/surface-parent?agentId=code-agent").await?,
        404,
        "delete missing thread",
    )?;
    Ok(())
}
