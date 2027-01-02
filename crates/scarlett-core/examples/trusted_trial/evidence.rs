use super::{Accepted, Error, Manifest, Member, Origin, Outcome, Snapshot};
use chrono::{DateTime, Utc};
use serde_json::Value;
use ring::signature::{ED25519, UnparsedPublicKey};
use sqlx::{Postgres, Transaction};

#[derive(sqlx::FromRow)]
struct Measurement {
    cost: Option<i64>,
    queued_at: Option<DateTime<Utc>>,
    completed_at: Option<DateTime<Utc>>,
    retries: i64,
    start_count: i64,
}

#[derive(sqlx::FromRow)]
struct Integration {
    run_id: String,
    effect_id: String,
    pending_start_id: String,
    revision: String,
    verifier_enrollment: String,
    started_at: DateTime<Utc>,
    integrated_at: DateTime<Utc>,
    manual: bool,
    autonomous: bool,
    verification: Value,
    public_key: Vec<u8>,
    signed_bytes: Vec<u8>,
    signature: Vec<u8>,
}

const MEASURE: &str = "WITH starts AS MATERIALIZED (
    SELECT p.id, p.created_at, p.updated_at, p.status, p.attempts,
         (SELECT count(*) FROM factory_work_item_attempt_archive a WHERE a.pending_start_id=p.id
           AND a.org_id=$1 AND a.factory_project_id=$2 AND a.work_item_id=$3 AND a.outcome='retrying') AS retired
      FROM public.factory_pending_starts p JOIN public.factory_run_bindings b
        ON b.id::text=p.binding_id AND b.org_id=p.org_id AND b.factory_project_id=p.factory_project_id
     WHERE p.org_id=$1 AND p.factory_project_id=$2 AND b.work_item_id=$3
       AND p.created_at >= $4 AND p.created_at < $5
     LIMIT 4097
), charges AS (
    SELECT s.id, count(DISTINCT (t.work_item_generation,t.attempt_ordinal)) FILTER (WHERE t.ticket_id IS NOT NULL) AS funded_attempts,
           bool_and(t.status='settled' AND t.updated_at < $5 AND t.actual_microusd IS NOT NULL) AS settled,
           sum(COALESCE(c.true_microusd,t.actual_microusd)) AS amount,
           max(GREATEST(t.updated_at,c.created_at)) AS reconciled_at
      FROM starts s LEFT JOIN public.factory_work_item_funding_tickets t
        ON t.pending_start_id=s.id AND t.org_id=$1 AND t.factory_project_id=$2 AND t.work_item_id=$3
      LEFT JOIN public.factory_work_item_funding_reconciliations c ON c.ticket_id=t.ticket_id
     GROUP BY s.id
)
SELECT CASE WHEN count(*) = 0 THEN 0
            WHEN count(*) > 4096 THEN NULL
            WHEN bool_and(s.status IN ('sent','failed')
                AND s.updated_at < $5 AND c.funded_attempts >= s.attempts AND s.attempts > 0
                AND c.settled AND c.reconciled_at < $5
                AND c.funded_attempts >= s.retired + 1)
              THEN sum(c.amount)::bigint END AS cost,
       min(s.created_at) AS queued_at,
       max(CASE WHEN s.status IN ('sent','failed')
                    AND s.updated_at < $5 AND c.reconciled_at < $5 AND c.settled
                    AND c.funded_attempts >= greatest(s.attempts,s.retired + 1)
                THEN greatest(s.updated_at,c.reconciled_at) ELSE $5 END) AS completed_at,
       coalesce(sum(greatest(s.attempts - 1,s.retired,0)),0)::bigint AS retries, count(*) AS start_count
  FROM starts s JOIN charges c ON c.id=s.id";

const INTEGRATIONS: &str = "SELECT r.run_id, x.effect_id, r.revision, p.id::text AS pending_start_id,
       r.verifier_enrollment::text AS verifier_enrollment,
       r.trial_started_at AS started_at,
       greatest(x.published_at,e.at,e.recorded_at) AS integrated_at,
       r.trial_origin='manual' AS manual,
       r.trial_origin='autonomous' AS autonomous,
       r.trial_verification->'document' AS verification, k.public_key,
       decode(r.trial_verification->>'bytes','hex') AS signed_bytes,
       decode(r.trial_verification->>'signature','hex') AS signature
  FROM public.factory_publication_receipts r
  JOIN public.scarlett_worker_identities k ON k.enrollment_id=r.verifier_enrollment
       AND k.project_id=r.factory_project_id AND k.registered_at_ms <= extract(epoch FROM r.created_at)*1000
       AND (k.revoked_at_ms IS NULL OR k.revoked_at_ms > extract(epoch FROM r.created_at)*1000)
  JOIN public.factory_pending_starts p ON p.id=r.pending_start_id AND p.binding_id=r.binding_id
       AND p.org_id=r.org_id AND p.factory_project_id=r.factory_project_id
  JOIN public.scarlett_protected_publication_effects x ON x.effect_id=r.protected_effect_id
       AND x.task_id=p.id::text AND x.generation=r.claim_generation AND x.repository=r.remote
       AND x.destination=r.target AND x.candidate_commit=r.revision AND x.tree=r.tree
       AND x.expected_previous=r.parent AND x.outcome='published'
  JOIN scarlett.event e ON e.kind='publish' AND e.org_id=r.org_id AND e.factory_project_id=r.factory_project_id
       AND e.work_item_id=r.trial_item AND e.run_id=r.run_id AND e.attempt=r.attempt
       AND e.detail->>'repository'=r.remote AND e.detail->>'branch'=regexp_replace(r.target,'^refs/heads/','')
       AND e.detail->>'kind'='protected_integration' AND e.detail->>'commit'=r.revision AND e.detail->>'tree'=r.tree
 WHERE r.org_id=$1 AND r.factory_project_id=$2 AND r.trial_item=$3
   AND p.created_at >= $4 AND p.created_at < $5 AND r.trial_started_at IS NOT NULL
   AND r.trial_started_at <= r.created_at AND x.published_at IS NOT NULL
   AND x.created_at >= p.created_at AND x.created_at <= r.created_at
   AND x.author_id=r.lease_owner AND x.approver_id<>x.author_id
   AND k.worker_id <> regexp_replace(r.lease_owner, ':[0-9]+:[0-9]+:[^:]+$', '')
   AND k.worker_id <> regexp_replace(regexp_replace(r.lease_owner, ':[0-9]+:[0-9]+:[^:]+$', ''), '^factory:', '')
   AND r.trial_started_at >= p.created_at - interval '1 millisecond'
   AND greatest(x.published_at,e.at,e.recorded_at) < $5 AND x.published_at >= r.created_at
   AND r.verifier_enrollment IS NOT NULL AND r.trial_verification IS NOT NULL
   AND r.trial_verification->'document'->>'worker_id'=r.lease_owner
   AND CASE WHEN r.trial_verification->'document'->>'expires' ~ '^[0-9]{1,16}$'
       THEN (r.trial_verification->'document'->>'expires')::bigint
          BETWEEN floor(extract(epoch FROM r.created_at))+1 AND floor(extract(epoch FROM r.created_at))+3600
       ELSE false END
   AND r.remote=$6 AND r.target=$7
   AND r.trial_verification->'document'->>'task_id'=p.id::text
   AND r.trial_verification->'document'->>'generation'=r.claim_generation::text
   AND r.trial_verification->'document'->>'author_id'=r.lease_owner
   AND r.trial_verification->'document'->>'reviewer_id'<>r.lease_owner
   AND r.trial_verification->'document'->>'tree'=r.tree AND r.trial_verification->'document'->>'repository'=r.remote
   AND r.trial_verification->'document'->>'branch'=x.candidate_branch
   AND r.trial_verification->'document'->>'base'=r.parent AND r.trial_verification->'document'->>'policy'='scarlett-cargo-v1'
   AND r.trial_verification->'document'->'approved'='true'::jsonb
   AND r.trial_verification->'document'->'formatted'='true'::jsonb
   AND r.trial_verification->'document'->>'failed'='0' AND r.trial_verification->'document'->>'ignored'='0'
   AND coalesce((SELECT a.parent FROM public.factory_work_item_attempt_archive a
     WHERE a.pending_start_id=p.id AND a.org_id=r.org_id AND a.factory_project_id=r.factory_project_id
       AND a.work_item_id=r.trial_item ORDER BY a.work_item_generation,a.attempt_ordinal LIMIT 1),r.parent)=$8
 ORDER BY integrated_at,x.effect_id LIMIT 257";

impl Integration {
    fn qualifies(&self, member: &Member) -> bool {
        self.verification["reviewer_id"].as_str().is_some_and(|id|
            id == format!("ed25519:{}", blake3::hash(&self.public_key).to_hex()))
            && UnparsedPublicKey::new(&ED25519, &self.public_key).verify(&self.signed_bytes, &self.signature).is_ok()
            && serde_json::from_slice::<Value>(&self.signed_bytes).is_ok_and(|doc| doc == self.verification)
            && self.verification["passed"].as_u64().is_some_and(|passed| passed > 0)
            && member.clauses.iter().all(|clause| matches!(self.verification["clause_evidence"][clause.as_str()].as_str(), Some("tested" | "proven")))
            && self.verification["required_tests"].as_array().is_some_and(|tests|
                member.gates.iter().all(|gate| tests.iter().any(|test| test.as_str() == Some(gate))))
    }

    fn accept(self) -> Accepted {
        let origin = if self.manual { Origin::Manual } else if self.autonomous { Origin::Autonomous } else { Origin::Unknown };
        Accepted { run_id: self.run_id, effect_id: self.effect_id, revision: self.revision,
            pending_start_id: self.pending_start_id,
            verifier_enrollment: self.verifier_enrollment, started_at: self.started_at, integrated_at: self.integrated_at, origin }
    }
}

pub(crate) async fn observe(tx: &mut Transaction<'_, Postgres>, manifest: &Manifest, member: &Member, baseline: bool) -> Result<Outcome, Error> {
    let (project, item, repo, target) = if baseline {
        (&manifest.baseline_project, &member.baseline_item, &member.baseline_repository, &member.baseline_destination)
    } else {
        (&manifest.candidate_project, &member.candidate_item, &member.candidate_repository, &member.candidate_destination)
    };
    let measurement = sqlx::query_as::<_, Measurement>(MEASURE)
        .bind(&manifest.org_id).bind(project).bind(item).bind(manifest.observation_start).bind(manifest.observation_end)
        .fetch_one(&mut **tx).await?;
    if measurement.start_count > 4096 { return Err(Error::Invalid("too many queued starts")); }
    let integrations = sqlx::query_as::<_, Integration>(INTEGRATIONS)
        .bind(&manifest.org_id).bind(project).bind(item).bind(manifest.observation_start).bind(manifest.observation_end)
        .bind(repo).bind(target).bind(&member.revision).fetch_all(&mut **tx).await?;
    if integrations.len() > super::MAX_MEMBERS { return Err(Error::Invalid("too many integrations for a member")); }
    let accepted = integrations.into_iter().find(|integration| integration.qualifies(member)).map(Integration::accept);
    Ok(Outcome { id: member.id.clone(), accepted, all_cost_microusd: measurement.cost,
        queued_at: measurement.queued_at, retries: measurement.retries, completed_at: measurement.completed_at })
}

pub(super) async fn capture(tx: &mut Transaction<'_, Postgres>, manifest: &Manifest) -> Result<Snapshot, Error> {
    let mut baseline = Vec::with_capacity(manifest.members.len());
    let mut candidate = Vec::with_capacity(manifest.members.len());
    for member in &manifest.members {
        baseline.push(observe(tx, manifest, member, true).await?);
        candidate.push(observe(tx, manifest, member, false).await?);
    }
    Ok(Snapshot { baseline, candidate })
}

pub(super) async fn index(tx: &mut Transaction<'_, Postgres>, manifest: &Manifest, evidence: &Snapshot) -> Result<(), Error> {
    for (baseline, outcomes) in [(true, &evidence.baseline), (false, &evidence.candidate)] {
        for (member, outcome) in manifest.members.iter().zip(outcomes) {
            let Some(accepted) = &outcome.accepted else { continue; };
            let (project, item) = if baseline { (&manifest.baseline_project, &member.baseline_item) }
                else { (&manifest.candidate_project, &member.candidate_item) };
            sqlx::query("INSERT INTO factory_trial_accepted_integrations
                (org_id,trial_id,project_id,work_item_id,run_id,commit_sha,effect_id,cost_pending_start_id,integrated_at)
                VALUES ($1,$2,$3,$4,$5,$6,$7,$8::uuid,$9)")
                .bind(&manifest.org_id).bind(&manifest.trial_id).bind(project).bind(item)
                .bind(&accepted.run_id).bind(&accepted.revision).bind(&accepted.effect_id)
                .bind(&accepted.pending_start_id).bind(accepted.integrated_at).execute(&mut **tx).await?;
        }
    }
    Ok(())
}
