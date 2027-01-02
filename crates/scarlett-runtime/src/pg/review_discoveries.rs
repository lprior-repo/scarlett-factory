use serde::Deserialize;
use serde_json::json;
use sqlx::{Postgres, Transaction};

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryKind {
    PropertyFailure,
    HoldoutFailure,
    FuzzCrash,
    PerformanceRegression,
    UnsafeCode,
    LibraryPanic,
    DependencyVulnerability,
    ApiBreak,
    Clone,
    Allocation,
    Unwrap,
    Duplication,
    DependencyDebt,
    ModuleSplit,
    ContractTemplate,
    FasterGate,
    Lint,
    Generator,
}

impl DiscoveryKind {
    fn label(self) -> (&'static str, &'static str) {
        match self {
            Self::PropertyFailure => ("defect", "property_failure"),
            Self::HoldoutFailure => ("defect", "holdout_failure"),
            Self::FuzzCrash => ("defect", "fuzz_crash"),
            Self::PerformanceRegression => ("defect", "performance_regression"),
            Self::UnsafeCode => ("risk", "unsafe_code"),
            Self::LibraryPanic => ("risk", "library_panic"),
            Self::DependencyVulnerability => ("risk", "dependency_vulnerability"),
            Self::ApiBreak => ("risk", "api_break"),
            Self::Clone => ("debt", "clone"),
            Self::Allocation => ("debt", "allocation"),
            Self::Unwrap => ("debt", "unwrap"),
            Self::Duplication => ("debt", "duplication"),
            Self::DependencyDebt => ("debt", "dependency_debt"),
            Self::ModuleSplit => ("debt", "module_split"),
            Self::ContractTemplate => ("improvement", "contract_template"),
            Self::FasterGate => ("improvement", "faster_gate"),
            Self::Lint => ("improvement", "lint"),
            Self::Generator => ("improvement", "generator"),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct ReviewDiscovery {
    pub kind: DiscoveryKind,
    pub title: String,
    pub evidence: String,
}

pub fn valid(discoveries: &[ReviewDiscovery]) -> bool {
    discoveries.len() <= 32 && discoveries.iter().all(|item| {
        !item.title.trim().is_empty() && item.title.len() <= 256
            && !item.evidence.trim().is_empty() && item.evidence.len() <= 8192
    })
}

pub async fn file(
    tx: &mut Transaction<'_, Postgres>,
    org: &str,
    project: &str,
    parent: &str,
    head: &str,
    initial: &str,
    discoveries: &[ReviewDiscovery],
) -> Result<(), sqlx::Error> {
    for item in discoveries {
        let (flow, kind) = item.kind.label();
        let metadata = json!({"flowItem": flow, "planType": "unplanned", "discoveredFrom": parent,
            "discoveryKind": kind, "evidence": item.evidence, "reviewedHeadSha": head});
        sqlx::query("WITH source AS (SELECT id, board FROM factory_board_items WHERE org_id=$1 AND factory_project_id=$2 AND id::text=$3), work AS (INSERT INTO factory_work_items (id,org_id,factory_project_id,title,description,created_at,updated_at) SELECT gen_random_uuid(),$1,$2,$4,$5,now(),now() FROM source RETURNING id) INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,parent_board_item_id,stages,stage_history,sessions,metadata,created_by,created_at,updated_at,changed_at) SELECT gen_random_uuid(),$1,$2,work.id::text,source.board,source.id::text,jsonb_build_array($7::text),jsonb_build_array(jsonb_build_object('stage',$7::text,'enteredAt',clock_timestamp(),'by','review')),'{}',$6,'review',now(),now(),now() FROM work CROSS JOIN source")
            .bind(org).bind(project).bind(parent).bind(&item.title).bind(&item.evidence).bind(metadata).bind(initial)
            .execute(&mut **tx).await?;
    }
    Ok(())
}
