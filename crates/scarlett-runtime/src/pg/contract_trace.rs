use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgPool;

#[path = "scope_record.rs"]
mod scope_record;
pub use scope_record::{Assessment, RecordError, record};

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LineCounts {
    pub before: u32,
    pub after: u32,
}

#[derive(sqlx::FromRow)]
struct Trace {
    work_item: String,
    version: i32,
    clauses: Value,
    draft: Option<Value>,
    publication: Option<Value>,
    checks: Option<Value>,
    readable: Option<bool>,
    assessments: Option<Value>,
    next: Option<String>,
}

const PAGE: &str = "WITH page AS MATERIALIZED (
    SELECT c.work_item_id,c.version,c.clauses,c.org_id,c.factory_project_id,
           lead(c.work_item_id) OVER (ORDER BY c.work_item_id) AS next
    FROM (SELECT work_item_id,version,clauses,org_id,factory_project_id
          FROM factory_clause_contracts WHERE org_id=$1 AND factory_project_id=$2
            AND state='accepted' AND ($3::text IS NULL OR work_item_id >= $3)
          ORDER BY work_item_id LIMIT 2) c ORDER BY c.work_item_id LIMIT 1
 ) SELECT c.work_item_id AS work_item,c.version,c.clauses,c.next,s.draft,
          CASE WHEN p.run_id IS NOT NULL THEN jsonb_build_object('run',p.run_id,
              'commit',p.revision,'tree',p.tree,'parent',p.parent,'document',p.doc,
              'hypothesis',p.hypothesis,'clause',p.clause) END AS publication,
          (SELECT jsonb_object_agg(k.check_kind,jsonb_build_object('status',k.status,'result',k.result,
              'flowItem',k.outcome_input#>'{metadata,flowItem}',
              'maxNetLines',k.outcome_input#>'{metadata,maxNetLines}',
              'minimumMutation',k.outcome_input#>'{metadata,minimumMutation}'))
             FROM scarlett_post_merge_checks k WHERE k.org_id=c.org_id AND k.project_id=c.factory_project_id
               AND k.work_item_id=c.work_item_id AND k.merge_commit_sha=p.revision
               AND k.run_id=md5(p.run_id)::uuid) AS checks,
          (SELECT h.verdict='approve' AND h.rubric#>'{ready_unchanged,yes}'='true'::jsonb
                   AND h.rubric#>'{minimal_change,yes}'='true'::jsonb
             FROM factory_change_reviews h WHERE h.org_id=c.org_id AND h.factory_project_id=c.factory_project_id
              AND h.head=p.revision AND (h.card_id=p.card OR h.parent_card_id=p.card)
              AND h.contract_version=c.version AND NOT h.self_review
             ORDER BY h.created_at DESC,h.card_revision DESC LIMIT 1) AS readable,
          (SELECT jsonb_object_agg(a.clause::text,a.value) FROM (
             SELECT DISTINCT ON (e.clause) e.clause,jsonb_build_object('record',e.record,
                 'by',e.recorded_by,'at',e.recorded_at,'sequence',e.sequence) AS value
             FROM factory_clause_scope_evidence e WHERE e.org_id=c.org_id AND e.factory_project_id=c.factory_project_id
               AND e.work_item_id=c.work_item_id AND e.version=c.version AND e.run_id=p.run_id AND e.revision=p.revision
             ORDER BY e.clause,e.sequence DESC LIMIT 256) a) AS assessments
    FROM page c LEFT JOIN factory_contract_submissions s USING(org_id,factory_project_id,work_item_id,version)
    LEFT JOIN LATERAL (
        SELECT r.work_item_id AS card,p.run_id,p.revision,p.tree,p.parent,p.trial_verification->'document' AS doc,
               r.locked_contract->'hypothesis' AS hypothesis,r.locked_contract->'clause' AS clause
        FROM factory_board_items b JOIN factory_run_bindings r ON r.org_id=b.org_id
            AND r.factory_project_id=b.factory_project_id AND r.work_item_id=b.id::text
        JOIN factory_publication_receipts p ON p.org_id=r.org_id AND p.factory_project_id=r.factory_project_id
            AND p.binding_id=r.id::text
        WHERE b.org_id=c.org_id AND b.factory_project_id=c.factory_project_id AND b.work_item_id=c.work_item_id
            AND r.locked_contract->'version'=to_jsonb(c.version) AND r.locked_contract->'draft'=s.draft
            AND s.decision='approved' AND s.draft#>'{contract,clauses}'=c.clauses
        ORDER BY p.created_at DESC,p.run_id DESC LIMIT 1
    ) p ON true WHERE s.decision='approved' OR s.decision IS NULL";

async fn load(pool: &PgPool, org: &str, project: &str, cursor: Option<&str>) -> sqlx::Result<Option<Trace>> {
    sqlx::query_as(PAGE).bind(org).bind(project).bind(cursor).fetch_optional(pool).await
}

pub async fn page(pool: &PgPool, org: &str, project: &str, cursor: Option<&str>) -> sqlx::Result<Value> {
    let Some(row) = load(pool, org, project, cursor).await? else { return Ok(json!({"contract":null})); };
    Ok(json!({"contract":row.report(),"next":row.next}))
}

impl Trace {
    fn verified(&self) -> Result<&Value, String> {
        let draft = self.draft.as_ref().ok_or("Approved submission unavailable")?;
        let published = self.publication.as_ref().ok_or("No publication for this approved version")?;
        let doc = &published["document"];
        if doc["approved"] != true || doc["failed"] != 0 || doc["ignored"] != 0 || doc["formatted"] != true
            || doc["tree"] != published["tree"] || doc["base"] != published["parent"]
            || !doc["toolchain"].as_str().is_some_and(|s| !s.trim().is_empty())
        {
            return Err("No passing verification for this exact tree and parent".into());
        }
        super::verify_matrix(draft, doc)?;
        Ok(doc)
    }

    fn report(&self) -> Value {
        let draft = self.draft.as_ref().unwrap_or(&Value::Null);
        let published = self.publication.as_ref().unwrap_or(&Value::Null);
        let source = draft["acceptance_test"].as_str();
        let result = self.verified();
        let verified = result.is_ok();
        let doc = result.as_ref().copied().unwrap_or(&Value::Null);
        let declared = if verified { None } else {
            source.map(|s| super::test_matrix::declared(s.as_bytes()))
        };
        let problem = declared.as_ref().and_then(|d| d.as_ref().err()).or_else(|| result.as_ref().err());
        let matrix = declared.as_ref().and_then(|v| v.as_ref().ok()).unwrap_or(&doc["contract_tests"][0]["clauses"]);
        let assessments = self.assessments.as_ref().unwrap_or(&Value::Null);
        let checks = self.checks.as_ref().unwrap_or(&Value::Null);
        let mut proven = 0_u32;
        let clauses = self.clauses.as_array().into_iter().flatten().take(256).map(|clause| {
            let key = clause["number"].to_string();
            let assessment = &assessments[&key];
            let level = &doc["clause_evidence"][format!("clause:{key}")];
            let failed = checks["specification"]["status"] == "failed";
            if verified && !failed && level == "proven" { proven += 1; }
            let status = if failed { "failed" } else if !verified { "broken link" }
                else if clause["kind"]["type"] == "limit" { "tests passed; check limit evidence" }
                else { "tests passed" };
            json!({"number":clause["number"],"requirement":clause["requirement"],"limit":clause["kind"]["evidence"],
                "tests":matrix[&key],"status":status,"level":level,"assessment":assessment})
        }).collect::<Vec<_>>();
        let lines = doc.get("economy").and_then(|v| LineCounts::deserialize(v).ok());
        json!({"workItem":self.work_item,"version":self.version,"clauses":clauses,
            "problem":problem,"digest":source.map(|s| blake3::hash(s.as_bytes()).to_hex().to_string()),
            "commit":published["commit"],"run":published["run"],"toolchain":doc["toolchain"],
            "package":doc["package"],"hypothesis":published["hypothesis"],"clause":published["clause"],
            "economy":economy(verified.then_some(proven),lines,checks,self.readable),"checks":checks})
    }
}

fn economy(proven: Option<u32>, lines: Option<LineCounts>, checks: &Value, readable: Option<bool>) -> Value {
    let mutation = &checks["mutation"]["result"];
    let benchmark = &checks["benchmark"]["result"];
    let spec = &checks["specification"];
    let net = lines.map(|l| i64::from(l.after)-i64::from(l.before));
    let line_budget = spec["maxNetLines"].as_i64();
    let line_ok = line_budget.zip(net).map(|(limit, delta)| delta <= limit);
    let mutation_ok = mutation["before"].as_f64().zip(mutation["after"].as_f64()).map(|(before, after)| {
        after >= before && spec["minimumMutation"].as_f64().is_none_or(|limit| after >= limit)
    });
    let performance = benchmark["performanceBudgetMet"].as_bool();
    let results = ["specification", "mutation", "benchmark"];
    let green = results.iter().all(|name| checks[*name]["status"] == "passed"
        && checks[*name]["result"]["budgetMet"] == true && checks[*name]["result"]["expectedDeltaMet"] != false)
        && checks.get("fuzz_replay").is_none_or(|k| k["status"] == "passed");
    let credited = green && readable == Some(true) && mutation_ok == Some(true) && performance == Some(true)
        && (line_budget.is_none() || line_ok == Some(true)) && proven.is_some();
    let density = proven.zip(lines).filter(|(_,l)| l.after > 0).map(|(n,l)| f64::from(n)*1000.0/f64::from(l.after));
    let deleted = net.filter(|_| credited).map(|n| (-n).max(0));
    let verdict = if spec["status"] == "failed" { "failed" }
        else if proven.is_none() || spec["status"] != "passed" { "not assessed" }
        else if credited { "checks green" }
        else if [line_ok,mutation_ok,performance,readable].contains(&Some(false)) || results.iter().any(|name| {
            checks[*name]["status"] == "failed" || checks[*name]["result"]["budgetMet"] == false
            || checks[*name]["result"]["expectedDeltaMet"] == false
        }) { "partial" } else { "blocked" };
    json!({"proven":proven,"perThousand":density,"nonTestLines":lines.map(|l| l.after),"netLines":net,
        "greenDeletedLines":deleted,"debtOutcome":deleted.is_some_and(|n| n>0) && spec["flowItem"]=="debt",
        "readable":readable,"mutationHeld":mutation_ok,"performanceHeld":performance,"lineBudgetHeld":line_ok,
        "verdict":verdict})
}
