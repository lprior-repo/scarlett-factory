use std::collections::HashMap;

use chrono::{DateTime, SecondsFormat, Utc};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::PgPool;

use super::factory_projects::is_uuid;

const WAITING_LIMIT: usize = 50;
const PROJECT_EXISTS: &str =
    "SELECT EXISTS (SELECT 1 FROM factory_projects WHERE org_id = $1 AND id = $2::uuid)";
const DECISIONS: &str = "SELECT d.id::text, d.work_item_id, d.actor, d.causal_chain, d.decision, \
    COALESCE(r.status,d.status) AS status, COALESCE(r.available_at,d.available_at) AS available_at, \
    COALESCE(r.lease_expires_at,d.lease_expires_at) AS lease_expires_at, d.created_at, \
    COALESCE(r.updated_at,d.updated_at) AS updated_at \
    FROM factory_deferred_decisions d LEFT JOIN factory_gitlab_authoring_retries r \
      ON r.decision_id=d.id AND r.org_id=d.org_id AND r.factory_project_id=d.factory_project_id \
      AND r.evaluation_id=d.evaluation_id AND r.work_item_id=d.work_item_id \
      AND r.idempotency_key=d.idempotency_key AND r.decision=d.decision \
    WHERE d.org_id = $1 AND d.factory_project_id = $2 \
    AND COALESCE(r.status,d.status) IN ('pending', 'retry', 'leased') \
    ORDER BY d.created_at ASC";
const CARDS: &str = "SELECT b.id::text, b.work_item_id, b.board, b.stages, w.id IS NOT NULL AS work_item_exists, \
    w.title, source.key, source.source_type, \
    CASE WHEN b.board = 'review' THEN EXISTS ( \
        SELECT 1 FROM factory_board_items r WHERE r.org_id = $1 AND r.factory_project_id = $2 \
        AND r.board = 'review' AND EXISTS (SELECT 1 FROM jsonb_array_elements_text(r.stages::jsonb) s(stage) \
            WHERE stage NOT IN ('done', 'canceled'))) ELSE false END AS review_kept \
    FROM factory_board_items b LEFT JOIN factory_work_items w ON w.id::text = b.work_item_id \
    LEFT JOIN LATERAL (SELECT s.key, s.source_type FROM factory_work_item_sources s \
        WHERE s.work_item_id = b.work_item_id ORDER BY (s.role IS NOT DISTINCT FROM 'attached'), \
        s.created_at, s.id LIMIT 1) source ON true \
    WHERE b.org_id = $1 AND b.factory_project_id = $2 AND b.id::text = ANY($3) \
    ORDER BY b.created_at ASC, b.id ASC";
const NEEDS_LEGACY_COPY: &str = "SELECT EXISTS (SELECT 1 FROM work_items l \
    WHERE l.org_id = $1 AND l.factory_project_id = $2 AND l.id::text = ANY($3) \
    AND NOT EXISTS (SELECT 1 FROM factory_board_items b WHERE b.id = l.id) \
    AND NOT EXISTS (SELECT 1 FROM factory_board_item_tombstones t WHERE t.id = l.id))";

#[derive(Clone, Copy, Serialize)]
pub(super) struct SlotUsage {
    #[serde(rename = "inUse")]
    pub(super) in_use: usize,
    pub(super) cap: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Slots {
    pub(super) automated: SlotUsage,
    pub(super) interactive: SlotUsage,
}

#[derive(sqlx::FromRow)]
struct Decision {
    id: String,
    work_item_id: Option<String>,
    actor: Option<Value>,
    causal_chain: Option<Value>,
    decision: Value,
    status: String,
    available_at: DateTime<Utc>,
    lease_expires_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

#[derive(sqlx::FromRow)]
struct Card {
    id: String,
    work_item_id: String,
    board: Option<String>,
    stages: Value,
    work_item_exists: bool,
    title: Option<String>,
    key: Option<String>,
    source_type: Option<String>,
    review_kept: bool,
}

#[derive(Clone, Copy)]
enum Lane {
    Automated,
    Interactive,
}

impl Lane {
    fn name(self) -> &'static str {
        match self {
            Self::Automated => "automated",
            Self::Interactive => "interactive",
        }
    }
}

impl Decision {
    fn lane(&self) -> Option<Lane> {
        let actor = self.actor.as_ref();
        let no_cause = match self.causal_chain.as_ref() {
            None | Some(Value::Null) => true,
            Some(Value::Array(chain)) => chain.is_empty(),
            Some(Value::String(chain)) => chain.is_empty(),
            Some(other) => other["length"].as_f64() == Some(0.0),
        };
        match self.decision["type"].as_str()? {
            "sendMessage" | "signalActivity"
                if self.decision["idleBehavior"] != "persist"
                    && no_cause
                    && actor.is_some_and(|actor| {
                        actor["type"] == "github"
                            && actor["human"].as_bool() == Some(true)
                            && actor["trusted"].as_bool() == Some(true)
                            && actor["factoryAuthored"].as_bool() == Some(false)
                    }) =>
            {
                Some(Lane::Interactive)
            }
            "invokeSkill" | "sendMessage" | "signalActivity" => Some(Lane::Automated),
            _ => None,
        }
    }

    fn card_id(&self) -> Option<&str> {
        self.work_item_id.as_deref().filter(|id| !id.is_empty())
    }

    fn entry(
        &self,
        lane: Lane,
        state: &'static str,
        since: DateTime<Utc>,
        cards: &HashMap<String, Value>,
    ) -> Value {
        json!({
            "decisionId": self.id,
            "state": state,
            "type": self.decision["type"],
            "lane": lane.name(),
            "role": self.decision["role"].as_str(),
            "skillName": if self.decision["type"] == "invokeSkill" { self.decision["skillName"].as_str() } else { None },
            "queuedSince": since.to_rfc3339_opts(SecondsFormat::Millis, true),
            "workItem": self.card_id().and_then(|id| cards.get(id)),
        })
    }
}

impl Card {
    fn projection(self) -> Option<(String, Value)> {
        let title = self.title?;
        let review_alias = self.board.as_deref() == Some("review") && !self.review_kept
            || self.board.is_none() && self.source_type.as_deref() == Some("pull-request");
        let phase = match self.stages.as_array()?.as_slice() {
            [phase] if review_alias && phase == "review" => Value::String("pr-review".into()),
            [phase] => phase.clone(),
            _ => Value::Null,
        };
        let board = if review_alias {
            Some("work".into())
        } else {
            self.board
        };
        let body = json!({ "id": self.id, "key": self.key, "title": title, "board": board, "phase": phase });
        Some((self.id, body))
    }
}

#[derive(Default)]
struct Waiting<'a> {
    count: usize,
    listed: Vec<&'a Decision>,
}

impl<'a> Waiting<'a> {
    fn push(&mut self, row: &'a Decision) {
        self.count += 1;
        if self.listed.len() < WAITING_LIMIT {
            self.listed.push(row);
        }
    }

    fn entries(&self, lane: Lane) -> impl Iterator<Item = (Lane, usize, &'a Decision)> + '_ {
        self.listed
            .iter()
            .enumerate()
            .map(move |(index, row)| (lane, index + 1, *row))
    }
}

#[derive(Default)]
struct Queue<'a> {
    claimed: Vec<(Lane, &'a Decision)>,
    interactive: Waiting<'a>,
    automated: Waiting<'a>,
}

impl<'a> Queue<'a> {
    fn collect(rows: &'a [Decision], now: DateTime<Utc>) -> Self {
        let mut queue = Self::default();
        let now = now.timestamp_millis();
        for row in rows {
            let Some(lane) = row.lane() else { continue };
            if row.status == "leased" {
                if row.lease_expires_at.map_or(0, |at| at.timestamp_millis()) > now {
                    queue.claimed.push((lane, row));
                    continue;
                }
            } else if row.available_at.timestamp_millis() > now {
                continue;
            }
            match lane {
                Lane::Interactive => queue.interactive.push(row),
                Lane::Automated => queue.automated.push(row),
            }
        }
        queue
    }

    fn listed(&self) -> impl Iterator<Item = (Lane, usize, &'a Decision)> + '_ {
        self.interactive
            .entries(Lane::Interactive)
            .chain(self.automated.entries(Lane::Automated))
            .take(WAITING_LIMIT)
    }

    fn card_ids(&self) -> Vec<&'a str> {
        let mut ids = self
            .claimed
            .iter()
            .map(|(_, row)| *row)
            .chain(self.listed().map(|(_, _, row)| row))
            .filter_map(Decision::card_id)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    fn body(self, slots: Option<Slots>, cards: &HashMap<String, Value>) -> Value {
        let claimed = self
            .claimed
            .iter()
            .map(|(lane, row)| row.entry(*lane, "claimed", row.updated_at, cards))
            .collect::<Vec<_>>();
        let queued = self
            .listed()
            .map(|(lane, position, row)| {
                let mut entry =
                    row.entry(lane, "waiting", row.created_at.max(row.available_at), cards);
                entry["position"] = json!(position);
                entry
            })
            .collect::<Vec<_>>();
        json!({
            "slots": slots.map(|slots| json!({"scope": "server", "inUse": slots.automated.in_use,
                "cap": slots.automated.cap, "interactive": slots.interactive})),
            "running": claimed.len(),
            "claimed": claimed,
            "queuedCount": self.automated.count + self.interactive.count,
            "queuedByLane": {"automated": self.automated.count, "interactive": self.interactive.count},
            "queued": queued,
        })
    }
}

pub(super) enum Read {
    Found(Value),
    ProjectNotFound,
    CorruptLinkage {
        board_id: String,
        work_item_id: String,
    },
    NeedsMigration,
}

pub(super) async fn read(
    pool: &PgPool,
    org: &str,
    project: &str,
    slots: Option<Slots>,
) -> Result<Read, sqlx::Error> {
    if !is_uuid(project)
        || !sqlx::query_scalar::<_, bool>(PROJECT_EXISTS)
            .bind(org)
            .bind(project)
            .fetch_one(pool)
            .await?
    {
        return Ok(Read::ProjectNotFound);
    }
    let now = Utc::now();
    let rows = sqlx::query_as::<_, Decision>(DECISIONS)
        .bind(org)
        .bind(project)
        .fetch_all(pool)
        .await?;
    let queue = Queue::collect(&rows, now);
    let ids = queue.card_ids();
    let mut cards = HashMap::new();
    if !ids.is_empty() {
        let rows = sqlx::query_as::<_, Card>(CARDS)
            .bind(org)
            .bind(project)
            .bind(&ids)
            .fetch_all(pool)
            .await?;
        let missing = rows.len() < ids.len();
        for row in rows {
            if !row.work_item_exists {
                return Ok(Read::CorruptLinkage {
                    board_id: row.id,
                    work_item_id: row.work_item_id,
                });
            }
            let Some((id, card)) = row.projection() else {
                return Ok(Read::NeedsMigration);
            };
            cards.insert(id, card);
        }
        if missing
            && sqlx::query_scalar::<_, bool>("SELECT to_regclass('work_items') IS NOT NULL")
                .fetch_one(pool)
                .await?
            && sqlx::query_scalar::<_, bool>(NEEDS_LEGACY_COPY)
                .bind(org)
                .bind(project)
                .bind(&ids)
                .fetch_one(pool)
                .await?
        {
            return Ok(Read::NeedsMigration);
        }
    }
    Ok(Read::Found(queue.body(slots, &cards)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decision(id: &str, status: &str, available: DateTime<Utc>) -> Decision {
        Decision {
            id: id.into(),
            work_item_id: None,
            actor: None,
            causal_chain: None,
            decision: json!({"type": "invokeSkill"}),
            status: status.into(),
            available_at: available,
            lease_expires_at: None,
            created_at: available,
            updated_at: available,
        }
    }

    #[test]
    fn reports_leases_and_local_capacity_separately_at_time_boundaries() {
        let now = DateTime::UNIX_EPOCH;
        let minute_later = now + chrono::TimeDelta::minutes(1);
        let mut expired = decision("expired", "leased", minute_later);
        expired.lease_expires_at = Some(now);
        let mut live = decision("live", "leased", now);
        live.lease_expires_at = Some(minute_later);
        let rows = [
            expired,
            live,
            decision("due", "pending", now),
            decision("future", "retry", minute_later),
        ];
        let slots = Slots {
            automated: SlotUsage { in_use: 2, cap: 8 },
            interactive: SlotUsage { in_use: 1, cap: 2 },
        };
        let report = Queue::collect(&rows, now).body(Some(slots), &HashMap::new());
        assert_eq!(
            report["slots"],
            json!({
                "scope": "server", "inUse": 2, "cap": 8, "interactive": {"inUse": 1, "cap": 2}
            })
        );
        assert_eq!(report["running"], 1);
        assert_eq!(report["claimed"][0]["decisionId"], "live");
        assert_eq!(report["queuedCount"], 2);
        assert_eq!(report["queued"][0]["decisionId"], "expired");
        assert_eq!(
            report["queued"][0]["queuedSince"],
            "1970-01-01T00:01:00.000Z"
        );
        assert_eq!(report["queued"][1]["decisionId"], "due");
        assert_eq!(
            Queue::collect(&rows, now).body(None, &HashMap::new())["slots"],
            Value::Null
        );
    }
}
