use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{Postgres, Transaction};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::units) struct Scope {
    estimated_changed_lines: u32,
    estimated_modules: u16,
    #[serde(default)]
    children: Vec<Child>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Child {
    title: String,
    description: String,
    estimated_changed_lines: u32,
    estimated_modules: u16,
}

fn small(lines: u32, modules: u16) -> bool {
    (1..=300).contains(&lines) || modules == 1
}

impl Scope {
    pub(in crate::units) fn parse(value: &Value) -> Result<Self, String> {
        if value["children"].as_array().is_some_and(|children| children.len() > 16) {
            return Err("Submit at most 16 child work items.".to_owned());
        }
        let scope: Self = Self::deserialize(value).map_err(|error| error.to_string())?;
        if scope.estimated_changed_lines == 0 || scope.estimated_modules == 0 {
            return Err("Provide positive line and module estimates.".to_owned());
        }
        if !scope.valid_children() {
            return Err("Oversized plans require 2–16 distinct, individually bounded child work items with a title and description.".to_owned());
        }
        Ok(scope)
    }

    fn valid_children(&self) -> bool {
        if small(self.estimated_changed_lines, self.estimated_modules) {
            return self.children.is_empty();
        }
        (2..=16).contains(&self.children.len()) && self.children.iter().enumerate().all(|(index, child)| {
            child.estimated_changed_lines > 0 && child.estimated_modules > 0
                && small(child.estimated_changed_lines, child.estimated_modules)
                && !child.title.trim().is_empty() && child.title.len() <= 256
                && !child.description.trim().is_empty() && child.description.len() <= 8192
                && !self.children.iter().take(index).any(|prior| prior.title.trim().eq_ignore_ascii_case(child.title.trim()))
        })
    }

    pub(super) fn stamp(&self, update: &mut Value) {
        update["estimatedChangedLines"] = self.estimated_changed_lines.into();
        update["estimatedModules"] = self.estimated_modules.into();
        update["scopeSplit"] = (!self.children.is_empty()).into();
    }

    pub(super) async fn split(&self, tx: &mut Transaction<'_, Postgres>, org: &str, project: &str, card: &str) -> Result<(), String> {
        const INSERT: &str = "WITH parent AS (
            SELECT org_id,factory_project_id,work_item_id,id,board,created_by,metadata
            FROM factory_board_items WHERE org_id=$7 AND factory_project_id=$1 AND id::text=$2
        ), child AS (
            INSERT INTO factory_work_items (id,org_id,factory_project_id,title,description,parent_work_item_id,created_at,updated_at)
            SELECT gen_random_uuid(),org_id,factory_project_id,$3,$4,work_item_id,now(),now() FROM parent RETURNING id
        ) INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,parent_board_item_id,
            stages,stage_history,sessions,metadata,created_by,created_at,updated_at,changed_at)
        SELECT gen_random_uuid(),p.org_id,p.factory_project_id,c.id::text,p.board,p.id::text,jsonb_build_array(phase.phase_key),
            jsonb_build_array(jsonb_build_object('stage',phase.phase_key,'enteredAt',now(),'by',p.created_by)),
            '{}'::jsonb,jsonb_strip_nulls(jsonb_build_object('estimatedChangedLines',$5::bigint,'estimatedModules',$6::int,
            'objectiveId',p.metadata->'objectiveId','keyResultId',p.metadata->'keyResultId','repoArea',p.metadata->'repoArea',
            'flowItem',CASE WHEN p.metadata->>'flowItem' IN ('feature','defect','risk','debt','improvement','triage') THEN p.metadata->>'flowItem' ELSE 'triage' END,'planType','unplanned',
            'discoveredFrom',p.id::text)),p.created_by,now(),now(),now()
        FROM parent p CROSS JOIN child c CROSS JOIN LATERAL (
            SELECT phase_key FROM board_phases WHERE org_id=p.org_id AND factory_project_id=p.factory_project_id
                AND board_key=COALESCE(p.board,'work') AND kind='resting' ORDER BY position LIMIT 1
        ) phase";
        for child in &self.children {
            let inserted = sqlx::query(INSERT).bind(project).bind(card)
                .bind(child.title.trim()).bind(child.description.trim())
                .bind(i64::from(child.estimated_changed_lines)).bind(i32::from(child.estimated_modules)).bind(org)
                .execute(&mut **tx).await.map_err(|error| error.to_string())?;
            if inserted.rows_affected() != 1 {
                return Err("No resting phase is configured for split work items.".to_owned());
            }
        }
        Ok(())
    }
}
