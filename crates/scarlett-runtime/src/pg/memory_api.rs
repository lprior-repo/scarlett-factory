use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

use super::scarlett_memory::{MemoryError, NewMessage, NewThread, Order};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryScope {
    pub org_id: String,
    pub project_id: Uuid,
}

impl MemoryScope {
    pub fn new(org_id: impl Into<String>, project_id: Uuid) -> Self {
        Self {
            org_id: org_id.into(),
            project_id,
        }
    }

    pub fn org_id(&self) -> &str {
        &self.org_id
    }

    pub fn project_id(&self) -> Uuid {
        self.project_id
    }
}

pub const THREAD_JSON: &str = r#"jsonb_build_object('id',id,'resourceId',"resourceId",'title',title,'metadata',metadata,'createdAt',to_char(COALESCE("createdAtZ","createdAt") AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'updatedAt',to_char(COALESCE("updatedAtZ","updatedAt") AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'))"#;

pub async fn create_thread(
    pool: &PgPool,
    scope: &MemoryScope,
    new: NewThread<'_>,
) -> Result<Option<Value>, MemoryError> {
    Ok(create_thread_in(pool, scope, new).await?)
}

pub(crate) async fn create_thread_in<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    scope: &MemoryScope,
    new: NewThread<'_>,
) -> sqlx::Result<Option<Value>> {
    let statement = format!(
        r#"INSERT INTO scarlett_threads (id,"resourceId",title,metadata,"createdAt","createdAtZ","updatedAt","updatedAtZ",org_id,project_id)
        VALUES ($1,$2,$3,$4,NOW(),NOW(),NOW(),NOW(),$5,$6)
        ON CONFLICT (id) DO UPDATE SET title=EXCLUDED.title,metadata=EXCLUDED.metadata,"updatedAt"=NOW(),"updatedAtZ"=NOW()
        WHERE scarlett_threads."resourceId"=EXCLUDED."resourceId" AND scarlett_threads.org_id=EXCLUDED.org_id AND scarlett_threads.project_id=EXCLUDED.project_id
        RETURNING {THREAD_JSON}"#
    );
    sqlx::query_scalar::<_, Value>(&statement)
        .bind(new.id)
        .bind(new.resource_id)
        .bind(new.title)
        .bind(new.metadata)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(executor)
        .await
}

pub async fn get_thread_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    thread_id: &str,
) -> Result<Option<Value>, MemoryError> {
    let statement = format!(
        r#"SELECT {THREAD_JSON} FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3"#
    );
    Ok(sqlx::query_scalar::<_, Value>(&statement)
        .bind(thread_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(&mut **tx)
        .await?)
}

pub async fn get_thread(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
) -> Result<Option<Value>, MemoryError> {
    let statement = format!(
        r#"SELECT {THREAD_JSON} FROM scarlett_threads WHERE id=$1 AND org_id=$2 AND project_id=$3"#
    );
    Ok(sqlx::query_scalar::<_, Value>(&statement)
        .bind(thread_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(pool)
        .await?)
}

pub async fn get_thread_resource(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    resource_id: &str,
) -> Result<Option<Value>, MemoryError> {
    get_thread_resource_in(pool, scope, thread_id, resource_id).await
}

pub async fn get_thread_resource_in<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    scope: &MemoryScope,
    thread_id: &str,
    resource_id: &str,
) -> Result<Option<Value>, MemoryError> {
    let statement = format!(
        r#"SELECT {THREAD_JSON} FROM scarlett_threads WHERE id=$1 AND "resourceId"=$2 AND org_id=$3 AND project_id=$4"#
    );
    Ok(sqlx::query_scalar::<_, Value>(&statement)
        .bind(thread_id)
        .bind(resource_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_optional(executor)
        .await?)
}

pub async fn ensure_thread(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    resource_id: &str,
) -> Result<bool, MemoryError> {
    let inserted = sqlx::query(
        r#"INSERT INTO scarlett_threads (id,"resourceId",title,"createdAt","createdAtZ","updatedAt","updatedAtZ",org_id,project_id)
        VALUES ($1,$2,'',NOW(),NOW(),NOW(),NOW(),$3,$4) ON CONFLICT (id) DO NOTHING"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .execute(pool)
    .await?
    .rows_affected();
    if inserted != 0 {
        return Ok(true);
    }
    Ok(get_thread_resource(pool, scope, thread_id, resource_id)
        .await?
        .is_some())
}

pub async fn append_turn(
    pool: &PgPool,
    scope: &MemoryScope,
    messages: &[NewMessage<'_>],
    prior: Option<&Value>,
) -> Result<(), MemoryError> {
    let mut tx = pool.begin().await?;
    append_turn_in(&mut tx, scope, messages, prior).await?;
    tx.commit().await.map_err(Into::into)
}

pub async fn append_turn_in(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    messages: &[NewMessage<'_>],
    prior: Option<&Value>,
) -> Result<(), MemoryError> {
    let mut ids = std::collections::HashSet::with_capacity(messages.len());
    if messages.iter().any(|message| !ids.insert(message.id)) {
        return Err(MemoryError::MessageScope);
    }
    write_append_messages(tx, scope, messages, prior).await
}

async fn write_append_messages(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    messages: &[NewMessage<'_>],
    prior: Option<&Value>,
) -> Result<(), MemoryError> {
    if messages.is_empty() {
        return Ok(());
    }
    let mut threads = messages
        .iter()
        .map(|message| (message.thread_id, message.resource_id))
        .collect::<Vec<_>>();
    threads.sort_unstable();
    threads.dedup();
    for (thread_id, resource_id) in threads {
        let updated = sqlx::query(
            r#"UPDATE scarlett_threads SET "updatedAt"=NOW(),"updatedAtZ"=NOW() WHERE id=$1 AND "resourceId"=$2 AND org_id=$3 AND project_id=$4"#,
        )
        .bind(thread_id)
        .bind(resource_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .execute(&mut **tx)
        .await?;
        if updated.rows_affected() != 1 {
            return Err(MemoryError::ThreadNotFound(thread_id.to_owned()));
        }
    }
    for message in messages {
        if let Some(prior) = prior.filter(|prior| prior["id"] == message.id) {
            if message.role != "assistant"
                || prior["role"] != "assistant"
                || prior["threadId"] != message.thread_id
                || prior["resourceId"] != message.resource_id
            {
                return Err(MemoryError::MessageScope);
            }
            let saved = sqlx::query(
                r#"UPDATE scarlett_messages SET content=$4 WHERE id=$1 AND thread_id=$2 AND "resourceId"=$3 AND org_id=$6 AND project_id=$7 AND role='assistant' AND public.scarlett_message_content(content)=$5"#,
            )
            .bind(message.id)
            .bind(message.thread_id)
            .bind(message.resource_id)
            .bind(message.content)
            .bind(&prior["content"])
            .bind(scope.org_id())
            .bind(scope.project_id())
            .execute(&mut **tx)
            .await?;
            if saved.rows_affected() == 0 {
                return Err(MemoryError::MessageScope);
            }
            continue;
        }
        let saved = sqlx::query(concat!(
            "INSERT INTO scarlett_messages (id,thread_id,content,role,type,\"createdAt\",\"createdAtZ\",\"resourceId\",org_id,project_id) ",
            "VALUES ($1,$2,$3,$4,",
            "CASE WHEN $4='signal' THEN COALESCE($3::text::json #>> '{metadata,signal,tagName}','v2') ",
            "WHEN $4='assistant' AND $3::text::json #>> '{parts,0,type}'='data-om-observation-start' THEN 'text' ELSE 'v2' END,",
            "COALESCE($5::text::timestamptz,NOW()) AT TIME ZONE 'UTC',COALESCE($5::text::timestamptz,NOW()),$6,$7,$8) ",
            "ON CONFLICT (id) DO UPDATE SET content=EXCLUDED.content,role=EXCLUDED.role,type=EXCLUDED.type ",
            "WHERE scarlett_messages.thread_id=EXCLUDED.thread_id AND scarlett_messages.\"resourceId\"=EXCLUDED.\"resourceId\" ",
            "AND scarlett_messages.org_id=EXCLUDED.org_id AND scarlett_messages.project_id=EXCLUDED.project_id"
        ))
        .bind(message.id)
        .bind(message.thread_id)
        .bind(message.content)
        .bind(message.role)
        .bind(message.created_at)
        .bind(message.resource_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .execute(&mut **tx)
        .await?;
        if saved.rows_affected() == 0 {
            return Err(MemoryError::MessageScope);
        }
    }
    Ok(())
}

pub async fn list_messages(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    resource_id: &str,
    offset: i64,
    limit: i64,
    order: Order,
) -> Result<Vec<Value>, MemoryError> {
    let direction = order.sql();
    let statement = format!(
        r#"{} AND org_id=$5 AND project_id=$6 ORDER BY "createdAt" {direction}, id {direction} LIMIT $3 OFFSET $4"#,
        super::scarlett_memory::SCOPED_MESSAGES
    );
    let messages = sqlx::query_scalar(&statement)
        .bind(thread_id)
        .bind(resource_id)
        .bind(limit)
        .bind(offset)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_all(pool)
        .await?;
    Ok(super::scarlett_memory::project_messages(messages))
}

pub async fn unobserved_messages(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    resource_id: &str,
) -> Result<Vec<Value>, MemoryError> {
    let statement = format!(
        r#"{} AND org_id=$4 AND project_id=$5
        AND {} >= COALESCE((
            SELECT date_trunc('milliseconds', "lastObservedAtZ" AT TIME ZONE 'UTC') + interval '1 millisecond'
            FROM "public"."scarlett_observational_memory"
            WHERE "lookupKey"=$3 AND "resourceId"=$2 AND org_id=$4 AND project_id=$5
            ORDER BY {} LIMIT 1
        ), '-infinity'::timestamp)
        ORDER BY "createdAt", id"#,
        super::scarlett_memory::SCOPED_MESSAGES,
        super::memory_messages::ORDER_KEY,
        super::om_record::GENERATION_ORDER
    );
    let messages = sqlx::query_scalar(&statement)
        .bind(thread_id)
        .bind(resource_id)
        .bind(crate::pg::om_record::lookup_key(
            Some(thread_id),
            resource_id,
        ))
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_all(pool)
        .await?;
    Ok(super::scarlett_memory::project_messages(messages))
}

type Discovered = (String, String, Option<String>);

const BEGIN_READ_COMMITTED: &str = "SET TRANSACTION ISOLATION LEVEL READ COMMITTED";

const DISCOVER_MESSAGES: &str = r#"SELECT id, thread_id, "resourceId" FROM scarlett_messages WHERE id = ANY($1) AND org_id=$2 AND project_id=$3"#;

const LOCK_THREADS: &str = r#"SELECT id, "resourceId" FROM scarlett_threads WHERE id = ANY($1) AND org_id=$2 AND project_id=$3 ORDER BY id COLLATE "C" FOR UPDATE"#;

const LOCK_MESSAGES: &str = r#"SELECT id, thread_id, "resourceId" FROM scarlett_messages WHERE id = ANY($1) AND org_id=$2 AND project_id=$3 ORDER BY id COLLATE "C" FOR UPDATE"#;

const DELETE_MESSAGE_TUPLE: &str = r#"DELETE FROM scarlett_messages WHERE id = $1 AND thread_id = $2 AND "resourceId" IS NOT DISTINCT FROM $3 AND org_id=$4 AND project_id=$5"#;

const BUMP_THREAD: &str = r#"UPDATE scarlett_threads SET "updatedAt"=NOW(),"updatedAtZ"=NOW() WHERE id=$1 AND org_id=$2 AND project_id=$3"#;
const BUMP_THREADS: &str = r#"UPDATE scarlett_threads SET "updatedAt"=NOW(),"updatedAtZ"=NOW() WHERE id=ANY($1) AND org_id=$2 AND project_id=$3 RETURNING id"#;

const INSERT_MESSAGE: &str = concat!(
    "INSERT INTO scarlett_messages (id, thread_id, content, role, type, \"createdAt\", \"createdAtZ\", \"resourceId\", org_id, project_id) ",
    "VALUES ($1,$2,$3,$4,",
    "CASE WHEN $4 = 'signal' THEN COALESCE($3::text::json #>> '{metadata,signal,tagName}', 'v2') ",
    "WHEN $4 = 'assistant' AND $3::text::json #>> '{parts,0,type}' = 'data-om-observation-start' THEN 'text' ",
    "ELSE 'v2' END, COALESCE($5::text::timestamptz,NOW()) AT TIME ZONE 'UTC',COALESCE($5::text::timestamptz,NOW()),$6,$7,$8) ",
    "ON CONFLICT (id) DO NOTHING",
);

const BRANCH_POINTS: &str = r#"
SELECT owner.id,owner."branchPointMessageId",owner."branchPointCreatedAt",TRUE
FROM scarlett_threads owner
WHERE owner.id=ANY($1) AND owner.org_id=$2 AND owner.project_id=$3 AND owner."parentThreadId" IS NOT NULL
UNION ALL
SELECT parent.id,child."branchPointMessageId",child."branchPointCreatedAt",FALSE
FROM scarlett_threads parent
JOIN scarlett_threads child ON child."parentThreadId"=parent.id AND child.org_id=parent.org_id AND child.project_id=parent.project_id
WHERE parent.id=ANY($1) AND parent.org_id=$2 AND parent.project_id=$3
"#;

const BRANCH_MESSAGE_STATES: &str = r#"SELECT u.ord,COALESCE(m."createdAtZ",m."createdAt" AT TIME ZONE 'UTC'),CASE WHEN m.id IS NULL THEN NULL ELSE public.scarlett_message_content(m.content)=public.scarlett_message_content(u.content) AND m.role=u.role END,CASE WHEN m.id IS NULL THEN COALESCE(u.created_at::timestamptz,NOW()) ELSE COALESCE(m."createdAtZ",m."createdAt" AT TIME ZONE 'UTC',NOW()) END FROM unnest($1::text[],$2::text[],$3::text[],$4::text[],$5::text[],$6::bool[]) WITH ORDINALITY AS u(id,thread_id,content,role,created_at,discovered,ord) LEFT JOIN scarlett_messages m ON u.discovered AND m.id=u.id AND m.thread_id=u.thread_id AND m.org_id=$7 AND m.project_id=$8"#;

const STORED_MESSAGE_TIMES: &str = r#"SELECT id,COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC') FROM scarlett_messages WHERE id=ANY($1) AND org_id=$2 AND project_id=$3"#;

const UPDATE_MESSAGE: &str = concat!(
    "UPDATE scarlett_messages SET content=$3, role=$4, type=",
    "CASE WHEN $4 = 'signal' THEN COALESCE($3::text::json #>> '{metadata,signal,tagName}', 'v2') ",
    "WHEN $4 = 'assistant' AND $3::text::json #>> '{parts,0,type}' = 'data-om-observation-start' THEN 'text' ",
    "ELSE 'v2' END ",
    " WHERE id=$1 AND thread_id=$2 AND \"resourceId\" IS NOT DISTINCT FROM $5 AND org_id=$6 AND project_id=$7",
);

pub async fn save_messages(
    pool: &PgPool,
    scope: &MemoryScope,
    messages: &[NewMessage<'_>],
) -> Result<(), MemoryError> {
    if messages.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    sqlx::query(BEGIN_READ_COMMITTED).execute(&mut *tx).await?;
    save_in_tx(&mut tx, scope, messages).await?;
    tx.commit().await.map_err(Into::into)
}

pub async fn delete_messages(
    pool: &PgPool,
    scope: &MemoryScope,
    ids: &[String],
) -> Result<(), MemoryError> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut tx = pool.begin().await?;
    sqlx::query(BEGIN_READ_COMMITTED).execute(&mut *tx).await?;
    delete_in_tx(&mut tx, scope, ids).await?;
    tx.commit().await.map_err(Into::into)
}

async fn save_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    messages: &[NewMessage<'_>],
) -> Result<(), MemoryError> {
    let mut requested: Vec<String> = messages.iter().map(|m| m.id.to_owned()).collect();
    requested.sort_unstable();
    requested.dedup();
    let discovered = discover_messages(tx, scope, &requested).await?;
    let parents = save_parent_threads(messages, &discovered);
    let locked = lock_threads(tx, scope, &parents).await?;
    let destinations = revalidate_destinations(&locked, messages)?;
    revalidate_sources(tx, scope, &discovered, &locked).await?;
    verify_sources_match_destinations(messages, &discovered)?;
    validate_save_branches(tx, scope, messages, &discovered, &parents).await?;
    let thread_ids = destinations
        .iter()
        .map(|(thread_id, _)| (*thread_id).to_owned())
        .collect::<Vec<_>>();
    bump_threads(tx, scope, thread_ids).await?;
    write_verified_plan(tx, scope, messages, &discovered).await
}

async fn delete_in_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    ids: &[String],
) -> Result<(), MemoryError> {
    let mut distinct: Vec<String> = ids.to_vec();
    distinct.sort_unstable();
    distinct.dedup();
    let discovered = discover_messages(tx, scope, &distinct).await?;
    if discovered.is_empty() {
        return Ok(());
    }
    let mut parents: Vec<String> = discovered
        .values()
        .map(|discovered| discovered.1.clone())
        .collect();
    parents.sort_unstable();
    parents.dedup();
    let locked = lock_threads(tx, scope, &parents).await?;
    revalidate_sources(tx, scope, &discovered, &locked).await?;
    validate_delete_branches(tx, scope, &discovered, &parents).await?;
    for (id, (_, thread_id, resource)) in discovered {
        let deleted = sqlx::query(DELETE_MESSAGE_TUPLE)
            .bind(id)
            .bind(thread_id)
            .bind(resource.as_deref())
            .bind(scope.org_id())
            .bind(scope.project_id())
            .execute(&mut **tx)
            .await?;
        if deleted.rows_affected() != 1 {
            return Err(MemoryError::MessageScope);
        }
    }
    Ok(())
}

#[derive(Clone)]
struct BranchPoint {
    message_id: String,
    created_at: chrono::DateTime<chrono::Utc>,
    own: bool,
}

fn at_or_before(id: &str, created_at: chrono::DateTime<chrono::Utc>, point: &BranchPoint) -> bool {
    created_at < point.created_at
        || (created_at == point.created_at && id <= point.message_id.as_str())
}

async fn branch_points(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    thread_ids: &[String],
) -> Result<HashMap<String, Vec<BranchPoint>>, MemoryError> {
    let rows =
        sqlx::query_as::<_, (String, String, chrono::DateTime<chrono::Utc>, bool)>(BRANCH_POINTS)
            .bind(thread_ids)
            .bind(scope.org_id())
            .bind(scope.project_id())
            .fetch_all(&mut **tx)
            .await?;
    let mut points: HashMap<String, Vec<BranchPoint>> = HashMap::new();
    for (thread_id, message_id, created_at, own) in rows {
        points.entry(thread_id).or_default().push(BranchPoint {
            message_id,
            created_at,
            own,
        });
    }
    Ok(points)
}

async fn validate_save_branches(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    messages: &[NewMessage<'_>],
    discovered: &BTreeMap<String, Discovered>,
    thread_ids: &[String],
) -> Result<(), MemoryError> {
    let points = branch_points(tx, scope, thread_ids).await?;
    let rows = sqlx::query_as::<
        _,
        (
            i64,
            Option<chrono::DateTime<chrono::Utc>>,
            Option<bool>,
            chrono::DateTime<chrono::Utc>,
        ),
    >(BRANCH_MESSAGE_STATES)
    .bind(
        messages
            .iter()
            .map(|message| message.id.to_owned())
            .collect::<Vec<_>>(),
    )
    .bind(
        messages
            .iter()
            .map(|message| message.thread_id.to_owned())
            .collect::<Vec<_>>(),
    )
    .bind(
        messages
            .iter()
            .map(|message| message.content.to_owned())
            .collect::<Vec<_>>(),
    )
    .bind(
        messages
            .iter()
            .map(|message| message.role.to_owned())
            .collect::<Vec<_>>(),
    )
    .bind(
        messages
            .iter()
            .map(|message| message.created_at)
            .collect::<Vec<_>>(),
    )
    .bind(
        messages
            .iter()
            .map(|message| discovered.contains_key(message.id))
            .collect::<Vec<_>>(),
    )
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_all(&mut **tx)
    .await?;
    let mut states = vec![None; messages.len()];
    for (ord, stored_at, unchanged, result_at) in rows {
        states[(ord - 1) as usize] = Some((stored_at.zip(unchanged), result_at));
    }
    for (message, state) in messages.iter().zip(states) {
        let Some((stored, result_at)) = state else {
            continue;
        };
        let (created_at, unchanged) = match stored {
            Some((created_at, unchanged)) => (created_at, unchanged),
            None => (result_at, false),
        };
        for point in points.get(message.thread_id).into_iter().flatten() {
            let stored_at_or_before = match stored {
                Some((stored_at, _)) => at_or_before(message.id, stored_at, point),
                None => false,
            };
            let result_at_or_before = at_or_before(message.id, created_at, point);
            if (point.own && result_at_or_before)
                || (result_at_or_before && (!stored_at_or_before || !unchanged))
            {
                return Err(MemoryError::BranchConflict);
            }
        }
    }
    Ok(())
}

async fn validate_delete_branches(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    discovered: &BTreeMap<String, Discovered>,
    thread_ids: &[String],
) -> Result<(), MemoryError> {
    let points = branch_points(tx, scope, thread_ids).await?;
    let ids = discovered.keys().cloned().collect::<Vec<_>>();
    let rows = sqlx::query_as::<_, (String, chrono::DateTime<chrono::Utc>)>(
        STORED_MESSAGE_TIMES,
    )
    .bind(&ids)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_all(&mut **tx)
    .await?;
    let stored = rows.into_iter().collect::<HashMap<_, _>>();
    for (id, (_, thread_id, _)) in discovered {
        let Some(created_at) = stored.get(id).copied() else {
            return Err(sqlx::Error::RowNotFound.into());
        };
        if points
            .get(thread_id)
            .into_iter()
            .flatten()
            .filter(|point| !point.own)
            .any(|point| at_or_before(id, created_at, point))
        {
            return Err(MemoryError::BranchConflict);
        }
    }
    Ok(())
}

fn save_parent_threads(
    messages: &[NewMessage<'_>],
    discovered: &BTreeMap<String, Discovered>,
) -> Vec<String> {
    let mut parents: Vec<String> = messages
        .iter()
        .map(|message| message.thread_id.to_owned())
        .chain(discovered.values().map(|discovered| discovered.1.clone()))
        .collect();
    parents.sort_unstable();
    parents.dedup();
    parents
}

async fn discover_messages(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    ids: &[String],
) -> Result<BTreeMap<String, Discovered>, MemoryError> {
    let rows = sqlx::query_as::<_, Discovered>(DISCOVER_MESSAGES)
        .bind(ids)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_all(&mut **tx)
        .await?;
    Ok(rows.into_iter().map(|row| (row.0.clone(), row)).collect())
}

async fn lock_threads(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    ids: &[String],
) -> Result<HashMap<String, Option<String>>, MemoryError> {
    let rows = sqlx::query_as::<_, (String, Option<String>)>(LOCK_THREADS)
        .bind(ids)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_all(&mut **tx)
        .await?;
    Ok(rows.into_iter().collect())
}

fn revalidate_destinations<'a>(
    locked: &HashMap<String, Option<String>>,
    messages: &'a [NewMessage<'a>],
) -> Result<Vec<(&'a str, &'a str)>, MemoryError> {
    let mut destinations: Vec<(&str, &str)> = messages
        .iter()
        .map(|message| (message.thread_id, message.resource_id))
        .collect();
    destinations.sort_unstable();
    destinations.dedup();
    for (thread_id, resource_id) in &destinations {
        match locked.get(*thread_id) {
            Some(Some(resource)) if resource == resource_id => {}
            _ => return Err(MemoryError::ThreadNotFound((*thread_id).to_owned())),
        }
    }
    Ok(destinations)
}

async fn revalidate_sources(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    discovered: &BTreeMap<String, Discovered>,
    locked: &HashMap<String, Option<String>>,
) -> Result<(), MemoryError> {
    for (_, thread_id, resource) in discovered.values() {
        match locked.get(thread_id.as_str()) {
            Some(parent_resource) if parent_resource.as_deref() == resource.as_deref() => {}
            _ => return Err(MemoryError::MessageScope),
        }
    }
    if discovered.is_empty() {
        return Ok(());
    }
    let ids = discovered.keys().cloned().collect::<Vec<_>>();
    let rows = sqlx::query_as::<_, Discovered>(LOCK_MESSAGES)
        .bind(&ids)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_all(&mut **tx)
        .await?;
    if rows.len() != discovered.len() {
        return Err(MemoryError::MessageScope);
    }
    for (id, thread_id, resource) in rows {
        let Some((_, expected_thread, expected_resource)) = discovered.get(&id) else {
            return Err(MemoryError::MessageScope);
        };
        if &thread_id != expected_thread
            || resource.as_deref() != expected_resource.as_deref()
        {
            return Err(MemoryError::MessageScope);
        }
    }
    Ok(())
}

fn verify_sources_match_destinations(
    messages: &[NewMessage<'_>],
    discovered: &BTreeMap<String, Discovered>,
) -> Result<(), MemoryError> {
    for message in messages {
        if let Some((_id, thread_id, resource)) = discovered.get(message.id)
            && (thread_id != message.thread_id || resource.as_deref() != Some(message.resource_id))
        {
            return Err(MemoryError::MessageScope);
        }
    }
    Ok(())
}

async fn bump_threads(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    thread_ids: Vec<String>,
) -> Result<(), MemoryError> {
    let bumped = sqlx::query_scalar::<_, String>(BUMP_THREADS)
        .bind(&thread_ids)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .fetch_all(&mut **tx)
        .await?;
    if bumped.len() != thread_ids.len() {
        let bumped = bumped.into_iter().collect::<HashSet<_>>();
        if let Some(missing) = thread_ids
            .iter()
            .find(|thread_id| !bumped.contains(thread_id.as_str()))
        {
            return Err(MemoryError::ThreadNotFound(missing.clone()));
        }
    }
    Ok(())
}

async fn write_verified_plan(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    messages: &[NewMessage<'_>],
    discovered: &BTreeMap<String, Discovered>,
) -> Result<(), MemoryError> {
    let mut inserted: HashMap<&str, (&str, &str)> = HashMap::with_capacity(messages.len());
    let mut ordered: Vec<_> = messages.iter().collect();
    ordered.sort_by_key(|message| message.id);
    for message in ordered {
        if discovered.contains_key(message.id) {
            update_message(tx, scope, message).await?;
            continue;
        }
        match inserted.get(message.id) {
            Some(previous) if *previous == (message.thread_id, message.resource_id) => {
                update_message(tx, scope, message).await?;
            }
            Some(_) => return Err(MemoryError::MessageScope),
            None => {
                if insert_message_only(tx, scope, message).await? {
                    inserted.insert(message.id, (message.thread_id, message.resource_id));
                } else {
                    return Err(MemoryError::MessageScope);
                }
            }
        }
    }
    Ok(())
}

async fn update_message(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    message: &NewMessage<'_>,
) -> Result<(), MemoryError> {
    let updated = sqlx::query(UPDATE_MESSAGE)
        .bind(message.id)
        .bind(message.thread_id)
        .bind(message.content)
        .bind(message.role)
        .bind(message.resource_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .execute(&mut **tx)
        .await?;
    if updated.rows_affected() == 1 {
        Ok(())
    } else {
        Err(MemoryError::MessageScope)
    }
}

async fn insert_message_only(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    message: &NewMessage<'_>,
) -> Result<bool, MemoryError> {
    let inserted = sqlx::query(INSERT_MESSAGE)
        .bind(message.id)
        .bind(message.thread_id)
        .bind(message.content)
        .bind(message.role)
        .bind(message.created_at)
        .bind(message.resource_id)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .execute(&mut **tx)
        .await?;
    Ok(inserted.rows_affected() == 1)
}

pub async fn physical_messages_tx(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    scope: &MemoryScope,
    thread_id: &str,
    resource_id: &str,
) -> Result<Vec<Value>, MemoryError> {
    let rows = sqlx::query_scalar::<_, Value>(
        r#"SELECT json_build_object('id',id,'content',content,'role',role,'createdAt',to_char(COALESCE("createdAtZ","createdAt") AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'threadId',thread_id,'resourceId',"resourceId",'type',type) FROM scarlett_messages WHERE thread_id=$1 AND "resourceId"=$2 AND org_id=$3 AND project_id=$4 ORDER BY COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC'),id"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_all(&mut **tx)
    .await?;
    Ok(rows.into_iter().map(project_message).collect())
}

pub async fn physical_messages(
    pool: &PgPool,
    scope: &MemoryScope,
    thread_id: &str,
    resource_id: &str,
) -> Result<Vec<Value>, MemoryError> {
    let rows = sqlx::query_scalar::<_, Value>(
        r#"SELECT json_build_object('id',id,'content',content,'role',role,'createdAt',to_char(COALESCE("createdAtZ","createdAt") AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'threadId',thread_id,'resourceId',"resourceId",'type',type,'createdAtValue',COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC')) FROM scarlett_messages WHERE thread_id=$1 AND "resourceId"=$2 AND org_id=$3 AND project_id=$4 ORDER BY COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC'),id"#,
    )
    .bind(thread_id)
    .bind(resource_id)
    .bind(scope.org_id())
    .bind(scope.project_id())
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(project_message).collect())
}

pub const MAX_INCLUDE_WINDOW: usize = 500;

#[derive(Clone, Debug)]
pub struct IncludeSpec {
    pub id: String,
    pub thread_id: Option<String>,
    pub previous: usize,
    pub next: usize,
}

const INCLUDE_WINDOW: &str = r#"
WITH anchor AS (
  SELECT id, thread_id, COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC') AS created
  FROM scarlett_messages
  WHERE org_id=$1 AND project_id=$2 AND "resourceId"=$3 AND id=$4
    AND ($5::text IS NULL OR thread_id=$5) AND NOT (thread_id = ANY($6))
  LIMIT 1
), nearby AS (
  (SELECT m.* FROM scarlett_messages m JOIN anchor a ON m.thread_id=a.thread_id
   WHERE m.org_id=$1 AND m.project_id=$2 AND m."resourceId"=$3
     AND (COALESCE(m."createdAtZ",m."createdAt" AT TIME ZONE 'UTC'),m.id) <= (a.created,a.id)
   ORDER BY COALESCE(m."createdAtZ",m."createdAt" AT TIME ZONE 'UTC') DESC,m.id DESC LIMIT $7 + 1)
  UNION ALL
  (SELECT m.* FROM scarlett_messages m JOIN anchor a ON m.thread_id=a.thread_id
   WHERE m.org_id=$1 AND m.project_id=$2 AND m."resourceId"=$3
     AND (COALESCE(m."createdAtZ",m."createdAt" AT TIME ZONE 'UTC'),m.id) > (a.created,a.id)
   ORDER BY COALESCE(m."createdAtZ",m."createdAt" AT TIME ZONE 'UTC'),m.id LIMIT $8)
)
SELECT json_build_object('id',id,'content',content,'role',role,'createdAt',to_char(COALESCE("createdAtZ","createdAt") AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),'threadId',thread_id,'resourceId',"resourceId",'type',type)
FROM nearby ORDER BY COALESCE("createdAtZ","createdAt" AT TIME ZONE 'UTC'),id"#;

pub async fn include_messages(
    pool: &PgPool,
    scope: &MemoryScope,
    resource_id: &str,
    specs: &[IncludeSpec],
    lineage_threads: &[String],
) -> Result<Vec<Value>, MemoryError> {
    let mut included = Vec::new();
    for spec in specs {
        let rows = sqlx::query_scalar::<_, Value>(INCLUDE_WINDOW)
            .bind(scope.org_id())
            .bind(scope.project_id())
            .bind(resource_id)
            .bind(&spec.id)
            .bind(spec.thread_id.as_deref().filter(|id| !id.is_empty()))
            .bind(lineage_threads)
            .bind(spec.previous.min(MAX_INCLUDE_WINDOW) as i64)
            .bind(spec.next.min(MAX_INCLUDE_WINDOW) as i64)
            .fetch_all(pool)
            .await?;
        included.extend(rows.into_iter().map(project_message));
    }
    Ok(included)
}

fn project_message(mut message: Value) -> Value {
    if let Some(object) = message.as_object_mut() {
        object.remove("createdAtValue");
        if let Some(content) = object.get_mut("content")
            && let Value::String(raw) = std::mem::replace(content, Value::Null)
        {
            *content = serde_json::from_str(&raw).unwrap_or(Value::String(raw));
        }
        if matches!(
            object.get("type").and_then(Value::as_str),
            None | Some("v2")
        ) {
            object.remove("type");
        }
    }
    message
}

pub async fn list_threads(
    pool: &PgPool,
    scope: &MemoryScope,
    resource_id: Option<&str>,
    metadata: Option<&Value>,
    offset: i64,
    limit: Option<i64>,
    field: &str,
    direction: Order,
) -> Result<(Vec<Value>, i64), MemoryError> {
    let total = sqlx::query_scalar::<_, i64>(
        r#"SELECT COUNT(*) FROM scarlett_threads WHERE org_id=$1 AND project_id=$2 AND ($3::text IS NULL OR "resourceId"=$3) AND ($4::jsonb IS NULL OR COALESCE(metadata,'{}'::jsonb) @> $4)"#,
    )
    .bind(scope.org_id())
    .bind(scope.project_id())
    .bind(resource_id)
    .bind(metadata)
    .fetch_one(pool)
    .await?;
    let direction = match direction {
        Order::Asc => "ASC",
        Order::Desc => "DESC",
    };
    let statement = format!(
        r#"SELECT {THREAD_JSON} FROM scarlett_threads WHERE org_id=$1 AND project_id=$2 AND ($3::text IS NULL OR "resourceId"=$3) AND ($4::jsonb IS NULL OR COALESCE(metadata,'{{}}'::jsonb) @> $4) ORDER BY COALESCE("{field}Z","{field}") {direction},id {direction} LIMIT $5 OFFSET $6"#
    );
    let rows = sqlx::query_scalar::<_, Value>(&statement)
        .bind(scope.org_id())
        .bind(scope.project_id())
        .bind(resource_id)
        .bind(metadata)
        .bind(limit.unwrap_or(i64::MAX))
        .bind(offset)
        .fetch_all(pool)
        .await?;
    Ok((rows, total))
}
