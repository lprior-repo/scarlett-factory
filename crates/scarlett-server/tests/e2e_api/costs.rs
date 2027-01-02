use serde_json::{Value, json};

use crate::e2e_support::{Call, Caller, Reply, Stack};

const PROVIDER: &str = "scripted";
const INPUT_TOKENS: i64 = 11;
const OUTPUT_TOKENS: i64 = 7;
const INPUT_MICROUSD_PER_MILLION: i64 = 100_000_000;
const OUTPUT_MICROUSD_PER_MILLION: i64 = 200_000_000;
const CALL_COST_MICROUSD: i64 = (INPUT_TOKENS * INPUT_MICROUSD_PER_MILLION
    + OUTPUT_TOKENS * OUTPUT_MICROUSD_PER_MILLION)
    / 1_000_000;
const BUDGET_LIMIT_MICROUSD: i64 = 3_000;

fn expect(call: &Call, status: u16, what: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        call.status == status,
        "{what}: expected {status}, got {} {}",
        call.status,
        call.text
    );
    Ok(())
}

fn funding_policy(project: &str) -> String {
    json!({"entries":[{
        "logicalTurnId":"factory-kickoff:item-1",
        "providerFundingScope":"billing-main",
        "provider":PROVIDER,
        "model":"scripted",
        "credentialScope":"system",
        "owner":"factory-owner",
        "endpoint":"https://provider.example/v1",
        "orgId":"org-1",
        "projectId":project,
        "workItemId":"item-1",
        "limitMicrousd":5_000_000,
        "perCallMaxMicrousd":CALL_COST_MICROUSD,
        "pricing":{
            "inputMicrousdPerMillion":INPUT_MICROUSD_PER_MILLION,
            "outputMicrousdPerMillion":OUTPUT_MICROUSD_PER_MILLION,
            "cachedInputReadMicrousdPerMillion":INPUT_MICROUSD_PER_MILLION,
            "cacheWriteMicrousdPerMillion":INPUT_MICROUSD_PER_MILLION
        },
        "retryPolicy":{"generationCap":3,"reservationMicrousd":CALL_COST_MICROUSD,"retryDelayMs":1500}
    }]})
    .to_string()
}

async fn register_provider(stack: &Stack) -> anyhow::Result<()> {
    let call = stack
        .post(
            &Caller::local(),
            "/web/config/custom-providers",
            &json!({"name":PROVIDER,"url":stack.provider().base(),"apiKey":"scripted-key","models":["scripted"]}),
        )
        .await?;
    anyhow::ensure!(
        matches!(call.status, 200 | 201),
        "provider registration: {} {}",
        call.status,
        call.text
    );
    Ok(())
}

async fn publish_agent(stack: &Stack, caller: &Caller, id: &str) -> anyhow::Result<()> {
    let call = stack
        .post(
            caller,
            "/api/stored/agents",
            &json!({
                "id":id,"name":id,"instructions":"Answer briefly.",
                "model":{"provider":PROVIDER,"name":"scripted"},"autoPublish":true
            }),
        )
        .await?;
    expect(&call, 200, "create agent")
}

fn budget_row<'a>(listed: &'a Call, budget: &str) -> Option<&'a Value> {
    listed.json["budgets"]
        .as_array()?
        .iter()
        .find(|row| row["budgetId"] == budget)
}

// The paid-call path is priced by the funding policy loaded from SCARLETT_FUNDING_POLICY
// (scarlett-runtime/src/funding_policy.rs:11, scarlett-server/src/main.rs:534). A call with
// 11 input and 7 output tokens costs ceil((11 * 100_000_000 + 7 * 200_000_000) / 1_000_000)
// = 2500 microUsd (scarlett-runtime/src/funding_policy.rs:593).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires SCARLETT_TEST_DISPOSABLE_DB=yes, disposable loopback SCARLETT_PG_TEST_URL and the cost routes from train/costcontrol"]
async fn paid_calls_total_exactly_and_deleting_a_budget_is_refused_while_calls_exist() -> anyhow::Result<()> {
    let policy = tempfile::NamedTempFile::new()?;
    std::fs::write(policy.path(), funding_policy("pending"))?;
    let mut stack = Stack::start_with(vec![(
        "SCARLETT_FUNDING_POLICY".into(),
        policy.path().display().to_string(),
    )])
    .await?;
    let mine = stack.project("costs-owner").await?;
    let other = stack.project("costs-foreign").await?;
    std::fs::write(policy.path(), funding_policy(&mine.to_string()))?;
    stack.restart().await?;
    register_provider(&stack).await?;
    let owner = Caller::project(mine);
    let budgets = format!("/web/factory/projects/{mine}/cost-budgets");

    let created = stack
        .send(
            &owner,
            "POST",
            &budgets,
            Some(
                json!({"tier":"cheap","unit":"microUsd","period":"daily","limit":BUDGET_LIMIT_MICROUSD.to_string()})
                    .to_string()
                    .into_bytes(),
            ),
            "application/json",
            &[("idempotency-key", "e2e-costs-money")],
        )
        .await?;
    anyhow::ensure!(
        matches!(created.status, 200 | 201),
        "create money budget: {} {}",
        created.status,
        created.text
    );
    let budget = created.json["budgetId"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("budget id missing: {}", created.text))?
        .to_owned();

    publish_agent(&stack, &owner, "e2e-costs-paid").await?;
    let ask = json!({"messages":[{"role":"user","content":"spend"}]});
    stack.provider().script([Reply::text("first paid answer")]);
    expect(
        &stack
            .post(&owner, "/api/agents/e2e-costs-paid/generate", &ask)
            .await?,
        200,
        "first paid call",
    )?;

    let after_first = stack.get(&owner, &budgets).await?;
    expect(&after_first, 200, "budgets after first call")?;
    let row = budget_row(&after_first, &budget)
        .ok_or_else(|| anyhow::anyhow!("budget missing: {}", after_first.text))?;
    anyhow::ensure!(
        row["spent"] == CALL_COST_MICROUSD.to_string().as_str(),
        "first call must total {CALL_COST_MICROUSD} microUsd, got {}",
        after_first.text
    );

    let before = stack.provider().requests().len();
    stack.provider().script([Reply::text("must never be requested")]);
    let refused = stack
        .post(&owner, "/api/agents/e2e-costs-paid/generate", &ask)
        .await?;
    anyhow::ensure!(
        matches!(refused.status, 402 | 409 | 429),
        "a second call past a {BUDGET_LIMIT_MICROUSD} microUsd limit must be refused, got {} {}",
        refused.status,
        refused.text
    );
    anyhow::ensure!(
        stack.provider().requests().len() == before,
        "the model was called past the budget"
    );
    let still = stack.get(&owner, &budgets).await?;
    let still_row = budget_row(&still, &budget)
        .ok_or_else(|| anyhow::anyhow!("budget missing: {}", still.text))?;
    anyhow::ensure!(
        still_row["spent"] == CALL_COST_MICROUSD.to_string().as_str(),
        "a refused call changed the total: {}",
        still.text
    );

    let delete = stack
        .delete(&owner, &format!("{budgets}/{budget}"))
        .await?;
    anyhow::ensure!(
        delete.status == 409,
        "a budget with recorded calls must not delete (expected 409 limit_enforcement_unavailable), got {} {}",
        delete.status,
        delete.text
    );
    let foreign = stack.get(&Caller::project(other), &budgets).await?;
    expect(&foreign, 404, "another project reads these totals")?;
    let own_foreign = stack
        .get(
            &Caller::project(other),
            &format!("/web/factory/projects/{other}/cost-budgets"),
        )
        .await?;
    expect(&own_foreign, 200, "the foreign project lists its own budgets")?;
    anyhow::ensure!(
        own_foreign.json["budgets"]
            .as_array()
            .is_some_and(Vec::is_empty),
        "the foreign project sees spend: {}",
        own_foreign.text
    );
    Ok(())
}
