use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use std::collections::HashSet;
use uuid::Uuid;

mod changes;
mod trace;
pub use trace::Direction;

#[derive(Debug, thiserror::Error)]
pub enum Failure {
    #[error("Invalid finding, evidence, or relationship")]
    Invalid,
    #[error("Finding, input, scope or card not found")]
    Missing,
    #[error("Project coordinator access required")]
    Forbidden,
    #[error("Revision or assignment is no longer current")]
    Conflict,
    #[error("Finding graph capacity exceeded")]
    Capacity,
    #[error(transparent)]
    Storage(#[from] sqlx::Error),
}

type Result<T, E = Failure> = std::result::Result<T, E>;

pub struct Access<'a> {
    pub org: &'a str,
    pub project: &'a str,
    pub instance: &'a str,
    pub actor: &'a str,
    pub scopes: &'a [String],
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Change {
    Record(Box<Record>),
    Retract { id: String, reason: String },
    Assign { id: String, card: String, kind: Work, owner: String, replaces: Option<String> },
}

macro_rules! names {
    ($name:ident, $($variant:ident => $text:literal),+) => {
        #[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
        pub enum $name { $(#[serde(rename = $text)] $variant),+ }
        impl $name {
            fn label(self) -> &'static str { match self { $(Self::$variant => $text),+ } }
        }
    };
}

names!(Work, Plan => "plan", Edit => "edit", Check => "check");
names!(State, Observation => "observation", Hypothesis => "hypothesis", Verified => "verified", Vote => "vote");
names!(Relation, DependsOn => "depends_on", Evidence => "evidence", Contract => "contract",
    VendoredFrom => "vendored_from", Requirement => "requirement", Tree => "tree", Compiler => "compiler",
    Snapshot => "snapshot", Policy => "policy", Test => "test", Environment => "environment");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input { id: String, relation: Relation }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    scope: String,
    previous: Option<String>,
    owner: String,
    state: State,
    summary: String,
    source: String,
    revision: String,
    evidence: String,
    assumptions: String,
    cost_micros: i64,
    invalidation: String,
    inputs: Vec<Input>,
}

fn identifier(value: &str) -> Result<Uuid> {
    Uuid::parse_str(value).map_err(|_| Failure::Invalid)
}

fn valid(value: &str, bound: usize) -> bool {
    !value.trim().is_empty() && value.len() <= bound && !value.contains('\0')
}

impl Record {
    fn validate(&self) -> Result<()> {
        if !valid(&self.owner, 256) || !valid(&self.scope, 512) || !valid(&self.summary, 2048)
            || !valid(&self.source, 1024) || !valid(&self.revision, 512) || !valid(&self.evidence, 4096)
            || !valid(&self.assumptions, 2048) || !valid(&self.invalidation, 2048)
            || !(0..=super::MAX_SAFE_INTEGER).contains(&self.cost_micros) || self.inputs.len() > 32 {
            return Err(Failure::Invalid);
        }
        let mut unique = HashSet::new();
        for input in &self.inputs {
            if !unique.insert((identifier(&input.id)?, input.relation.label())) { return Err(Failure::Invalid); }
        }
        Ok(())
    }
}

impl Access<'_> {
    pub async fn change(&self, pool: &PgPool, change: Change) -> Result<Value> {
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL statement_timeout='10s'").execute(&mut *tx).await?;
        let coordinator: bool = sqlx::query_scalar("SELECT created_by=$3 FROM projects
            WHERE org_id=$1 AND id::text=$2 FOR UPDATE")
            .bind(self.org).bind(self.project).bind(self.actor).fetch_optional(&mut *tx).await?.ok_or(Failure::Missing)?;
        let value = match change {
            Change::Record(record) => {
                record.validate()?;
                if !coordinator && (record.owner != self.actor || record.state == State::Verified) {
                    return Err(Failure::Forbidden);
                }
                self.record(&mut tx, &record, coordinator).await?
            }
            Change::Retract { id, reason } => {
                if !valid(&reason, 2048) { return Err(Failure::Invalid); }
                let root = self.selected(&mut tx, identifier(&id)?).await?;
                if !coordinator && root.owner_id != self.actor { return Err(Failure::Forbidden); }
                if !root.live { return Err(Failure::Conflict); }
                self.invalidate(&mut tx, &root, "refuted", &reason).await?
            }
            Change::Assign { id, card, kind, owner, replaces } => {
                if !coordinator { return Err(Failure::Forbidden); }
                if !valid(&owner, 256) { return Err(Failure::Invalid); }
                let root = self.selected(&mut tx, identifier(&id)?).await?;
                let work = changes::Assignment { card: identifier(&card)?, kind, owner, replaces: replaces.as_deref().map(identifier).transpose()? };
                self.assign(&mut tx, &root, work).await?
            }
        };
        tx.commit().await?;
        Ok(value)
    }

    async fn selected(&self, db: &mut PgConnection, id: Uuid) -> Result<Selected> {
        sqlx::query_as("SELECT id,series,version,scope_id,owner_id,ended_at IS NULL AS live,state
            FROM engineering_finding_revisions WHERE org_id=$1 AND project_id=$2 AND instance_key=$3
            AND scope_id=ANY($4) AND id=$5")
            .bind(self.org).bind(self.project).bind(self.instance).bind(self.scopes).bind(id)
            .fetch_optional(db).await?.ok_or(Failure::Missing)
    }

    async fn record(&self, db: &mut PgConnection, record: &Record, coordinator: bool) -> Result<Value> {
        if !self.scopes.contains(&record.scope) { return Err(Failure::Missing); }
        let id = Uuid::new_v4();
        let (series, version) = match &record.previous {
            None => (id, 1),
            Some(previous) => {
                let prior = self.selected(db, identifier(previous)?).await?;
                if prior.scope_id != record.scope { return Err(Failure::Missing); }
                if !coordinator && prior.owner_id != self.actor { return Err(Failure::Forbidden); }
                if prior.live { self.invalidate(db, &prior, "stale", "Superseded by a new revision").await?; }
                (prior.series, prior.version.checked_add(1).ok_or(Failure::Capacity)?)
            }
        };
        let inputs = self.inputs(db, record).await?;
        let created: DateTime<Utc> = sqlx::query_scalar("INSERT INTO engineering_finding_revisions
            (org_id,project_id,instance_key,scope_id,id,series,version,owner_id,created_by,state,
             summary,source,revision,evidence,assumptions,cost_micros,invalidation)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)
            ON CONFLICT DO NOTHING RETURNING created_at")
            .bind(self.org).bind(self.project).bind(self.instance).bind(&record.scope).bind(id)
            .bind(series).bind(version).bind(&record.owner).bind(self.actor).bind(record.state.label())
            .bind(&record.summary).bind(&record.source).bind(&record.revision).bind(&record.evidence)
            .bind(&record.assumptions).bind(record.cost_micros).bind(&record.invalidation)
            .fetch_optional(&mut *db).await?.ok_or(Failure::Conflict)?;
        let kinds: Vec<_> = record.inputs.iter().map(|input| input.relation.label()).collect();
        sqlx::query("INSERT INTO engineering_inputs (org_id,project_id,instance_key,scope_id,result,premise,relation,valid_from)
            SELECT $1,$2,$3,$4,$5,premise,relation,$6 FROM unnest($7::uuid[],$8::text[]) AS edges(premise,relation)")
            .bind(self.org).bind(self.project).bind(self.instance).bind(&record.scope).bind(id)
            .bind(created).bind(&inputs).bind(&kinds).execute(&mut *db).await?;
        Ok(json!({"id":id.to_string(),"series":series.to_string(),"version":version}))
    }

    async fn inputs(&self, db: &mut PgConnection, record: &Record) -> Result<Vec<Uuid>> {
        let inputs = record.inputs.iter().map(|input| identifier(&input.id)).collect::<Result<Vec<_>>>()?;
        let states: Vec<String> = sqlx::query_scalar("SELECT r.state FROM unnest($5::uuid[]) AS ids(input_id)
            JOIN engineering_finding_revisions r ON r.id=ids.input_id WHERE r.org_id=$1 AND r.project_id=$2
            AND r.instance_key=$3 AND r.scope_id=$4 AND r.ended_at IS NULL LIMIT 32")
            .bind(self.org).bind(self.project).bind(self.instance).bind(&record.scope).bind(&inputs).fetch_all(db).await?;
        if states.len() != inputs.len() { return Err(Failure::Missing); }
        if record.state == State::Verified && states.iter().any(|state| state == "vote" || state == "hypothesis") {
            return Err(Failure::Invalid);
        }
        Ok(inputs)
    }
}

#[derive(sqlx::FromRow)]
struct Selected {
    id: Uuid,
    series: Uuid,
    version: i32,
    scope_id: String,
    owner_id: String,
    live: bool,
    state: String,
}
