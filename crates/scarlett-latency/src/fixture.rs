use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

pub const PROJECT_COUNT: usize = 4;
pub const ROWS_PER_TABLE: usize = 10_000;
pub const ORG_ID: &str = "local";
const BATCH_SIZE: usize = 500;
const GRAPH_SOURCE: &str = "nodes: {only: {step: noop}}\n";
const GRAPH_DIGEST: [u8; 32] = [7; 32];
const REQUEST_DIGEST: [u8; 32] = [9; 32];
const FAR_FUTURE_MS: i64 = 4_102_444_800_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub id: Uuid,
    pub org_id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agent {
    pub id: String,
    pub version_id: String,
    pub project_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resource {
    pub id: String,
    pub project_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thread {
    pub id: String,
    pub resource_id: String,
    pub project_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub id: String,
    pub thread_id: String,
    pub resource_id: String,
    pub project_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Dataset {
    pub id: String,
    pub item_id: String,
    pub version: i32,
    pub project_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Run {
    pub id: Uuid,
    pub project_id: Uuid,
    pub start_key: String,
    pub idempotency_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunRecord {
    pub run_id: Uuid,
    pub seq: i64,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowRun {
    pub workflow_name: String,
    pub run_id: String,
    pub resource_id: String,
    pub thread_id: String,
    pub project_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkflowEvent {
    pub workflow_name: String,
    pub run_id: String,
    pub seq: i32,
    pub kind: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schedule {
    pub id: String,
    pub agent_id: String,
    pub project_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleTrigger {
    pub id: String,
    pub schedule_id: String,
    pub run_id: String,
    pub project_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trace {
    pub trace_id: String,
    pub span_id: String,
    pub run_id: String,
    pub thread_id: String,
    pub project_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Score {
    pub id: String,
    pub scorer_id: String,
    pub trace_id: String,
    pub span_id: String,
    pub run_id: String,
    pub project_id: Uuid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    pub run_id: Uuid,
    pub hash: String,
    pub stage_id: String,
    pub relative_path: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cost {
    pub idem_key: String,
    pub run_id: String,
    pub project_id: Uuid,
    pub cost_usd: f64,
}

#[derive(Clone, Debug)]
pub struct Fixture {
    pub pool: PgPool,
    pub shard: i16,
    pub org_id: String,
    pub projects: Vec<Project>,
    pub agents: Vec<Agent>,
    pub resources: Vec<Resource>,
    pub threads: Vec<Thread>,
    pub messages: Vec<Message>,
    pub datasets: Vec<Dataset>,
    pub runs: Vec<Run>,
    pub run_records: Vec<RunRecord>,
    pub workflow_runs: Vec<WorkflowRun>,
    pub workflow_events: Vec<WorkflowEvent>,
    pub schedules: Vec<Schedule>,
    pub schedule_triggers: Vec<ScheduleTrigger>,
    pub traces: Vec<Trace>,
    pub scores: Vec<Score>,
    pub artifacts: Vec<Artifact>,
    pub costs: Vec<Cost>,
}

impl Fixture {
    pub fn project(&self, project_id: Uuid) -> Option<&Project> {
        self.projects.iter().find(|project| project.id == project_id)
    }

    pub fn agents_for(&self, project_id: Uuid) -> impl Iterator<Item = &Agent> {
        self.agents.iter().filter(move |agent| agent.project_id == project_id)
    }

    pub fn runs_for(&self, project_id: Uuid) -> impl Iterator<Item = &Run> {
        self.runs.iter().filter(move |run| run.project_id == project_id)
    }

    pub fn traces_for(&self, project_id: Uuid) -> impl Iterator<Item = &Trace> {
        self.traces.iter().filter(move |trace| trace.project_id == project_id)
    }
}

fn project_id(index: usize) -> Uuid {
    Uuid::from_u128(0x1000 + index as u128)
}

fn run_id(index: usize) -> Uuid {
    Uuid::from_u128(0x2000_0000_0000_0000_0000_0000_0000_0000 + index as u128)
}

fn text(domain: &str, index: usize) -> String {
    format!("fixture-{domain}-{index:08}")
}

fn hash(index: usize) -> String {
    format!("{index:064x}")
}

fn project_index(index: usize) -> usize {
    index % PROJECT_COUNT
}

fn scoped_project(projects: &[Project], index: usize) -> Uuid {
    projects[project_index(index)].id
}

async fn install(pool: &PgPool) -> Result<i16, sqlx::Error> {
    let shards = scarlett_runtime::flow::owner::install(pool).await?;
    let shard = shards.first().copied().unwrap_or(0);
    let mut tx = pool.begin().await?;
    for sql in [
        include_str!("../../../migrations/whole-schema-scarlett.sql"),
        include_str!("../../../migrations/whole-schema-boards.sql"),
        include_str!("../../../migrations/whole-schema-projects-runs.sql"),
        include_str!("../../../migrations/whole-schema-spans.sql"),
        include_str!("../../../migrations/0130-api-blobs.sql"),
        include_str!("../../../migrations/0240-schedules-project-scope.sql"),
        include_str!("../../../migrations/0340-stored-resource-scope.sql"),
        include_str!("../../../migrations/0410-observability-project-scope.sql"),
        include_str!("../../../migrations/0320-run-stream.sql"),
    ] {
        sqlx::raw_sql(sql).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    scarlett_runtime::events::ensure_schema(pool).await?;
    Ok(shard)
}

async fn seed_projects(
    tx: &mut Transaction<'_, Postgres>,
    org_id: &str,
) -> Result<Vec<Project>, sqlx::Error> {
    let projects = (0..PROJECT_COUNT)
        .map(|index| Project {
            id: project_id(index),
            org_id: org_id.to_owned(),
        })
        .collect::<Vec<_>>();
    let ids = projects.iter().map(|project| project.id).collect::<Vec<_>>();
    let orgs = vec![org_id.to_owned(); PROJECT_COUNT];
    let names = (0..PROJECT_COUNT).map(|index| format!("Latency fixture {index}")).collect::<Vec<_>>();
    sqlx::query(
        "INSERT INTO public.factory_projects (id,org_id,created_by,name,created_at,updated_at) \
         SELECT id,org,'local',name,now(),now() FROM UNNEST($1::uuid[],$2::text[],$3::text[]) \
         AS p(id,org,name) ON CONFLICT (id) DO NOTHING",
    )
    .bind(&ids)
    .bind(&orgs)
    .bind(&names)
    .execute(&mut **tx)
    .await?;
    Ok(projects)
}

async fn seed_agents(
    tx: &mut Transaction<'_, Postgres>,
    projects: &[Project],
    org_id: &str,
) -> Result<Vec<Agent>, sqlx::Error> {
    let agents = (0..ROWS_PER_TABLE)
        .map(|index| Agent {
            id: text("agent", index),
            version_id: text("agent-version", index),
            project_id: scoped_project(projects, index),
        })
        .collect::<Vec<_>>();
    for batch in agents.chunks(BATCH_SIZE) {
        let ids = batch.iter().map(|agent| agent.id.clone()).collect::<Vec<_>>();
        let version_ids = batch.iter().map(|agent| agent.version_id.clone()).collect::<Vec<_>>();
        let project_ids = batch.iter().map(|agent| agent.project_id).collect::<Vec<_>>();
        let orgs = vec![org_id.to_owned(); batch.len()];
        sqlx::query(
            "INSERT INTO public.scarlett_agent_versions \
             (id,\"agentId\",\"versionNumber\",name,instructions,model,\"createdAt\",\"createdAtZ\",org_id,project_id) \
             SELECT version_id,id,1,'Fixture agent','Fixture instructions',\
             '{\"provider\":\"fixture\",\"id\":\"noop\"}',now(),now(),org,project \
             FROM UNNEST($1::text[],$2::text[],$3::text[],$4::uuid[]) AS a(version_id,id,org,project) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&version_ids)
        .bind(&ids)
        .bind(&orgs)
        .bind(&project_ids)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_agents \
             (id,status,\"activeVersionId\",\"authorId\",visibility,metadata,\"favoriteCount\",\
             \"createdAt\",\"updatedAt\",\"createdAtZ\",\"updatedAtZ\",org_id,project_id) \
             SELECT id,'published',version_id,'local','private','{}',0,now(),now(),now(),now(),org,project \
            FROM UNNEST($1::text[],$2::text[],$3::text[],$4::uuid[]) AS a(id,version_id,org,project) \
            ON CONFLICT (org_id,project_id,id) DO NOTHING",
        )
        .bind(&ids)
        .bind(&version_ids)
        .bind(&orgs)
        .bind(&project_ids)
        .execute(&mut **tx)
        .await?;
    }
    Ok(agents)
}

async fn seed_resources_threads_messages(
    tx: &mut Transaction<'_, Postgres>,
    projects: &[Project],
    org_id: &str,
) -> Result<(Vec<Resource>, Vec<Thread>, Vec<Message>), sqlx::Error> {
    let resources = (0..ROWS_PER_TABLE)
        .map(|index| Resource {
            id: text("resource", index),
            project_id: scoped_project(projects, index),
        })
        .collect::<Vec<_>>();
    let threads = (0..ROWS_PER_TABLE)
        .map(|index| Thread {
            id: text("thread", index),
            resource_id: resources[index].id.clone(),
            project_id: resources[index].project_id,
        })
        .collect::<Vec<_>>();
    let messages = (0..ROWS_PER_TABLE)
        .map(|index| Message {
            id: text("message", index),
            thread_id: threads[index].id.clone(),
            resource_id: resources[index].id.clone(),
            project_id: resources[index].project_id,
        })
        .collect::<Vec<_>>();
    for batch in resources.chunks(BATCH_SIZE) {
        let ids = batch.iter().map(|resource| resource.id.clone()).collect::<Vec<_>>();
        let project_ids = batch.iter().map(|resource| resource.project_id).collect::<Vec<_>>();
        let orgs = vec![org_id.to_owned(); batch.len()];
        sqlx::query(
            "INSERT INTO public.scarlett_resources \
             (id,\"workingMemory\",metadata,\"createdAt\",\"updatedAt\",\"createdAtZ\",\"updatedAtZ\",org_id,project_id) \
             SELECT id,'{}','{}',now(),now(),now(),now(),org,project \
             FROM UNNEST($1::text[],$2::text[],$3::uuid[]) AS r(id,org,project) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&ids)
        .bind(&orgs)
        .bind(&project_ids)
        .execute(&mut **tx)
        .await?;
    }
    for batch in threads.chunks(BATCH_SIZE) {
        let ids = batch.iter().map(|thread| thread.id.clone()).collect::<Vec<_>>();
        let resource_ids = batch.iter().map(|thread| thread.resource_id.clone()).collect::<Vec<_>>();
        let titles = (0..batch.len()).map(|index| format!("Fixture thread {index}")).collect::<Vec<_>>();
        let project_ids = batch.iter().map(|thread| thread.project_id).collect::<Vec<_>>();
        let orgs = vec![org_id.to_owned(); batch.len()];
        sqlx::query(
            "INSERT INTO public.scarlett_threads \
             (id,\"resourceId\",title,metadata,\"createdAt\",\"updatedAt\",\"createdAtZ\",\"updatedAtZ\",org_id,project_id) \
             SELECT id,resource_id,title,'{}',now(),now(),now(),now(),org,project \
             FROM UNNEST($1::text[],$2::text[],$3::text[],$4::text[],$5::uuid[]) \
             AS t(id,resource_id,title,org,project) ON CONFLICT (id) DO NOTHING",
        )
        .bind(&ids)
        .bind(&resource_ids)
        .bind(&titles)
        .bind(&orgs)
        .bind(&project_ids)
        .execute(&mut **tx)
        .await?;
    }
    for batch in messages.chunks(BATCH_SIZE) {
        let ids = batch.iter().map(|message| message.id.clone()).collect::<Vec<_>>();
        let thread_ids = batch.iter().map(|message| message.thread_id.clone()).collect::<Vec<_>>();
        let resource_ids = batch.iter().map(|message| message.resource_id.clone()).collect::<Vec<_>>();
        let project_ids = batch.iter().map(|message| message.project_id).collect::<Vec<_>>();
        let orgs = vec![org_id.to_owned(); batch.len()];
        sqlx::query(
            "INSERT INTO public.scarlett_messages \
             (id,thread_id,content,role,type,\"createdAt\",\"resourceId\",\"createdAtZ\",org_id,project_id) \
             SELECT id,thread_id,'Fixture message content','user','text',now(),resource_id,now(),org,project \
             FROM UNNEST($1::text[],$2::text[],$3::text[],$4::text[],$5::uuid[]) \
             AS m(id,thread_id,resource_id,org,project) ON CONFLICT (id) DO NOTHING",
        )
        .bind(&ids)
        .bind(&thread_ids)
        .bind(&resource_ids)
        .bind(&orgs)
        .bind(&project_ids)
        .execute(&mut **tx)
        .await?;
    }
    Ok((resources, threads, messages))
}

async fn seed_datasets(
    tx: &mut Transaction<'_, Postgres>,
    projects: &[Project],
    org_id: &str,
) -> Result<Vec<Dataset>, sqlx::Error> {
    let datasets = (0..ROWS_PER_TABLE)
        .map(|index| Dataset {
            id: text("dataset", index),
            item_id: text("dataset-item", index),
            version: 1,
            project_id: scoped_project(projects, index),
        })
        .collect::<Vec<_>>();
    for batch in datasets.chunks(BATCH_SIZE) {
        let ids = batch.iter().map(|dataset| dataset.id.clone()).collect::<Vec<_>>();
        let item_ids = batch.iter().map(|dataset| dataset.item_id.clone()).collect::<Vec<_>>();
        let names = (0..batch.len()).map(|index| format!("Fixture dataset {index}")).collect::<Vec<_>>();
        let project_text = batch.iter().map(|dataset| dataset.project_id.to_string()).collect::<Vec<_>>();
        let orgs = vec![org_id.to_owned(); batch.len()];
        let versions = batch.iter().map(|dataset| dataset.version).collect::<Vec<_>>();
        sqlx::query(
            "INSERT INTO public.scarlett_datasets \
             (id,name,description,metadata,\"inputSchema\",\"groundTruthSchema\",\"requestContextSchema\",tags,\
             \"targetType\",\"targetIds\",\"scorerIds\",\"organizationId\",\"projectId\",\"candidateKey\",\"candidateId\",\
             version,\"createdAt\",\"updatedAt\",\"createdAtZ\",\"updatedAtZ\") \
             SELECT id,name,'Fixture dataset','{}','{}','{}','{}','[]','agent','[]','[]',org,project,key,id,version,\
             now(),now(),now(),now() \
             FROM UNNEST($1::text[],$2::text[],$3::text[],$4::text[],$5::text[],$6::int[]) \
             AS d(id,name,org,project,key,version) ON CONFLICT (id) DO NOTHING",
        )
        .bind(&ids)
        .bind(&names)
        .bind(&orgs)
        .bind(&project_text)
        .bind(&ids)
        .bind(&versions)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_dataset_versions (id,\"datasetId\",version,\"createdAt\",\"createdAtZ\") \
             SELECT version_id,id,version,now(),now() \
             FROM UNNEST($1::text[],$2::text[],$3::int[]) AS v(version_id,id,version) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&item_ids)
        .bind(&ids)
        .bind(&versions)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_dataset_items \
             (id,\"datasetVersion\",\"datasetId\",\"externalId\",\"organizationId\",\"projectId\",\"validTo\",\"isDeleted\",\
             input,\"groundTruth\",\"requestContext\",metadata,source,\"expectedTrajectory\",\"toolMocks\",\
             \"unmockedToolPolicy\",\"scorerIds\",\"createdAt\",\"updatedAt\",\"createdAtZ\",\"updatedAtZ\") \
             SELECT item_id,version,id,item_id,org,project,NULL,false,'{\"input\":\"fixture\"}',\
             '{\"output\":\"fixture\"}',NULL,'{}',NULL,NULL,NULL,NULL,'[]',now(),now(),now(),now() \
             FROM UNNEST($1::text[],$2::text[],$3::text[],$4::text[],$5::int[]) \
             AS i(item_id,id,org,project,version) ON CONFLICT (id,\"datasetVersion\") DO NOTHING",
        )
        .bind(&item_ids)
        .bind(&ids)
        .bind(&orgs)
        .bind(&project_text)
        .bind(&versions)
        .execute(&mut **tx)
        .await?;
    }
    Ok(datasets)
}

async fn seed_runs(
    tx: &mut Transaction<'_, Postgres>,
    projects: &[Project],
    org_id: &str,
    shard: i16,
) -> Result<(Vec<Run>, Vec<RunRecord>), sqlx::Error> {
    let runs = (0..ROWS_PER_TABLE)
        .map(|index| Run {
            id: run_id(index),
            project_id: scoped_project(projects, index),
            start_key: text("run", index),
            idempotency_key: text("idempotency", index),
        })
        .collect::<Vec<_>>();
    let records = runs
        .iter()
        .map(|run| RunRecord {
            run_id: run.id,
            seq: 1,
            kind: "fixture".to_owned(),
        })
        .collect::<Vec<_>>();
    sqlx::query(
        "INSERT INTO flow.graph (digest,source,body) VALUES ($1,$2,$3) ON CONFLICT (digest) DO NOTHING",
    )
    .bind(GRAPH_DIGEST.as_slice())
    .bind(GRAPH_SOURCE)
    .bind(GRAPH_SOURCE.as_bytes())
    .execute(&mut **tx)
    .await?;
    for batch in runs.chunks(BATCH_SIZE) {
        let ids = batch.iter().map(|run| run.id).collect::<Vec<_>>();
        let project_text = batch.iter().map(|run| run.project_id.to_string()).collect::<Vec<_>>();
        let start_keys = batch.iter().map(|run| run.start_key.clone()).collect::<Vec<_>>();
        let idempotency_keys = batch.iter().map(|run| run.idempotency_key.clone()).collect::<Vec<_>>();
        let orgs = vec![org_id.to_owned(); batch.len()];
        let titles = (0..batch.len()).map(|index| format!("Fixture run {index}")).collect::<Vec<_>>();
        sqlx::query(
            "INSERT INTO flow.run \
             (run_id,shard,project_id,start_key,graph_digest,engine_version,status,created_at,finished_at) \
             SELECT id,$1,project,start_key,$2,1,'success',now(),now() \
             FROM UNNEST($3::uuid[],$4::text[],$5::text[]) AS r(id,project,start_key) \
             ON CONFLICT (run_id) DO NOTHING",
        )
        .bind(shard)
        .bind(GRAPH_DIGEST.as_slice())
        .bind(&ids)
        .bind(&project_text)
        .bind(&start_keys)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_runs \
             (org,project_id,run_id,request_digest,title,labels,settings,workflow,source,context,engine_version,idempotency_key) \
             SELECT org,project,id,$1,title,'{}','{}','fixture','fixture','{}',1,idem \
             FROM UNNEST($2::text[],$3::text[],$4::uuid[],$5::text[],$6::text[]) \
             AS r(org,project,id,title,idem) ON CONFLICT (org,project_id,run_id) DO NOTHING",
        )
        .bind(REQUEST_DIGEST.as_slice())
        .bind(&orgs)
        .bind(&project_text)
        .bind(&ids)
        .bind(&titles)
        .bind(&idempotency_keys)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_run_records (org,project_id,run_id,seq,kind,body) \
             SELECT org,project,id,1,'fixture','{\"fixture\":true}' \
             FROM UNNEST($1::text[],$2::text[],$3::uuid[]) AS r(org,project,id) \
             ON CONFLICT (org,project_id,run_id,seq) DO NOTHING",
        )
        .bind(&orgs)
        .bind(&project_text)
        .bind(&ids)
        .execute(&mut **tx)
        .await?;
    }
    Ok((runs, records))
}

async fn seed_workflows(
    tx: &mut Transaction<'_, Postgres>,
    projects: &[Project],
    resources: &[Resource],
    threads: &[Thread],
) -> Result<(Vec<WorkflowRun>, Vec<WorkflowEvent>), sqlx::Error> {
    let workflow_runs = (0..ROWS_PER_TABLE)
        .map(|index| WorkflowRun {
            workflow_name: "fixture-workflow".to_owned(),
            run_id: text("workflow-run", index),
            resource_id: resources[index].id.clone(),
            thread_id: threads[index].id.clone(),
            project_id: scoped_project(projects, index),
        })
        .collect::<Vec<_>>();
    let workflow_events = workflow_runs
        .iter()
        .map(|run| WorkflowEvent {
            workflow_name: run.workflow_name.clone(),
            run_id: run.run_id.clone(),
            seq: 1,
            kind: "start".to_owned(),
        })
        .collect::<Vec<_>>();
    for batch in workflow_runs.chunks(BATCH_SIZE) {
        let workflow_names = batch.iter().map(|run| run.workflow_name.clone()).collect::<Vec<_>>();
        let run_ids = batch.iter().map(|run| run.run_id.clone()).collect::<Vec<_>>();
        let resource_ids = batch.iter().map(|run| run.resource_id.clone()).collect::<Vec<_>>();
        let thread_ids = batch.iter().map(|run| run.thread_id.clone()).collect::<Vec<_>>();
        let tokens = batch.iter().map(|run| run.run_id.clone()).collect::<Vec<_>>();
        sqlx::query(
            "INSERT INTO public.scarlett_workflow_runs \
             (workflow_name,run_id,\"resourceId\",\"threadId\",status,header,\"lastSeq\",\"startStateSeq\",\
             \"stateShared\",\"stateSeq\",\"statePatchCount\",\"statePatchBytes\",\"stateBytes\",\"runToken\",\
             \"createdAt\",\"updatedAt\",\"createdAtZ\",\"updatedAtZ\") \
             SELECT name,run_id,resource_id,thread_id,'success','{}',1,0,false,1,0,0,NULL,token,\
             now(),now(),now(),now() \
             FROM UNNEST($1::text[],$2::text[],$3::text[],$4::text[],$5::text[]) \
             AS w(name,run_id,resource_id,thread_id,token) \
             ON CONFLICT (workflow_name,run_id) DO NOTHING",
        )
        .bind(&workflow_names)
        .bind(&run_ids)
        .bind(&resource_ids)
        .bind(&thread_ids)
        .bind(&tokens)
        .execute(&mut **tx)
        .await?;
    }
    for batch in workflow_events.chunks(BATCH_SIZE) {
        let workflow_names = batch.iter().map(|event| event.workflow_name.clone()).collect::<Vec<_>>();
        let run_ids = batch.iter().map(|event| event.run_id.clone()).collect::<Vec<_>>();
        let seqs = batch.iter().map(|event| event.seq).collect::<Vec<_>>();
        let kinds = batch.iter().map(|event| event.kind.clone()).collect::<Vec<_>>();
        sqlx::query(
            "INSERT INTO public.scarlett_workflow_run_entries \
             (workflow_name,run_id,seq,kind,step_id,payload,first_seq) \
             SELECT name,run_id,seq,kind,'only','{\"fixture\":true}',seq \
             FROM UNNEST($1::text[],$2::text[],$3::int[],$4::text[]) AS e(name,run_id,seq,kind) \
             ON CONFLICT (workflow_name,run_id,seq) DO NOTHING",
        )
        .bind(&workflow_names)
        .bind(&run_ids)
        .bind(&seqs)
        .bind(&kinds)
        .execute(&mut **tx)
        .await?;
    }
    Ok((workflow_runs, workflow_events))
}

async fn seed_traces(
    tx: &mut Transaction<'_, Postgres>,
    projects: &[Project],
    threads: &[Thread],
    runs: &[Run],
    org_id: &str,
) -> Result<Vec<Trace>, sqlx::Error> {
    let traces = (0..ROWS_PER_TABLE)
        .map(|index| Trace {
            trace_id: text("trace", index),
            span_id: text("span", index),
            run_id: runs[index].id.to_string(),
            thread_id: threads[index].id.clone(),
            project_id: scoped_project(projects, index),
        })
        .collect::<Vec<_>>();
    for batch in traces.chunks(BATCH_SIZE) {
        let trace_ids = batch.iter().map(|trace| trace.trace_id.clone()).collect::<Vec<_>>();
        let span_ids = batch.iter().map(|trace| trace.span_id.clone()).collect::<Vec<_>>();
        let run_ids = batch.iter().map(|trace| trace.run_id.clone()).collect::<Vec<_>>();
        let thread_ids = batch.iter().map(|trace| trace.thread_id.clone()).collect::<Vec<_>>();
        let project_ids = batch.iter().map(|trace| trace.project_id).collect::<Vec<_>>();
        let orgs = vec![org_id.to_owned(); batch.len()];
        sqlx::query(
            "INSERT INTO public.scarlett_ai_spans \
             (\"traceId\",\"spanId\",name,\"spanType\",\"isEvent\",\"startedAt\",\"parentSpanId\",\
             \"entityType\",\"entityId\",\"organizationId\",\"resourceId\",\"runId\",\"threadId\",\
             \"endedAt\",\"createdAt\",\"updatedAt\",project_id,outcome) \
             SELECT trace_id,span_id,'fixture-span','llm',false,now(),NULL,'agent',run_id,org,\
             thread_id,run_id,thread_id,now(),now(),now(),project,'success' \
             FROM UNNEST($1::text[],$2::text[],$3::text[],$4::text[],$5::text[],$6::uuid[]) \
             AS s(trace_id,span_id,run_id,thread_id,org,project) \
             ON CONFLICT (\"traceId\",\"spanId\") DO NOTHING",
        )
        .bind(&trace_ids)
        .bind(&span_ids)
        .bind(&run_ids)
        .bind(&thread_ids)
        .bind(&orgs)
        .bind(&project_ids)
        .execute(&mut **tx)
        .await?;
    }
    Ok(traces)
}

async fn seed_scores(
    tx: &mut Transaction<'_, Postgres>,
    projects: &[Project],
    traces: &[Trace],
    runs: &[Run],
    org_id: &str,
) -> Result<Vec<Score>, sqlx::Error> {
    let scores = (0..ROWS_PER_TABLE)
        .map(|index| Score {
            id: text("score", index),
            scorer_id: text("scorer", index % 16),
            trace_id: traces[index].trace_id.clone(),
            span_id: traces[index].span_id.clone(),
            run_id: runs[index].id.to_string(),
            project_id: scoped_project(projects, index),
        })
        .collect::<Vec<_>>();
    for batch in scores.chunks(BATCH_SIZE) {
        let ids = batch.iter().map(|score| score.id.clone()).collect::<Vec<_>>();
        let scorer_ids = batch.iter().map(|score| score.scorer_id.clone()).collect::<Vec<_>>();
        let trace_ids = batch.iter().map(|score| score.trace_id.clone()).collect::<Vec<_>>();
        let span_ids = batch.iter().map(|score| score.span_id.clone()).collect::<Vec<_>>();
        let run_ids = batch.iter().map(|score| score.run_id.clone()).collect::<Vec<_>>();
        let project_text = batch.iter().map(|score| score.project_id.to_string()).collect::<Vec<_>>();
        let orgs = vec![org_id.to_owned(); batch.len()];
        sqlx::query(
            "INSERT INTO public.scarlett_scorers \
             (id,\"scorerId\",\"traceId\",\"spanId\",\"runId\",scorer,score,reason,metadata,input,output,\
             source,\"organizationId\",\"userId\",\"projectId\",\"createdAt\",\"updatedAt\",\"createdAtZ\",\"updatedAtZ\") \
             SELECT id,scorer_id,trace_id,span_id,run_id,'{\"type\":\"fixture\"}',0.5,'fixture','{}',\
             '{}','{}','fixture',org,'local',project,now(),now(),now(),now() \
             FROM UNNEST($1::text[],$2::text[],$3::text[],$4::text[],$5::text[],$6::text[],$7::text[]) \
             AS s(id,scorer_id,trace_id,span_id,run_id,org,project) ON CONFLICT (id) DO NOTHING",
        )
        .bind(&ids)
        .bind(&scorer_ids)
        .bind(&trace_ids)
        .bind(&span_ids)
        .bind(&run_ids)
        .bind(&orgs)
        .bind(&project_text)
        .execute(&mut **tx)
        .await?;
    }
    Ok(scores)
}

async fn seed_artifacts(
    tx: &mut Transaction<'_, Postgres>,
    runs: &[Run],
) -> Result<Vec<Artifact>, sqlx::Error> {
    let artifacts = (0..ROWS_PER_TABLE)
        .map(|index| Artifact {
            run_id: runs[index].id,
            hash: hash(index + 1),
            stage_id: text("stage", index % 8),
            relative_path: format!("fixture/output-{index:08}.txt"),
        })
        .collect::<Vec<_>>();
    let contents = (0..ROWS_PER_TABLE)
        .map(|index| format!("fixture artifact payload {index}\n").into_bytes())
        .collect::<Vec<Vec<u8>>>();
    let sizes = contents.iter().map(|content| content.len() as i64).collect::<Vec<_>>();
    for (batch_index, batch) in artifacts.chunks(BATCH_SIZE).enumerate() {
        let run_ids = batch.iter().map(|artifact| artifact.run_id).collect::<Vec<_>>();
        let hashes = batch.iter().map(|artifact| artifact.hash.clone()).collect::<Vec<_>>();
        let stage_ids = batch.iter().map(|artifact| artifact.stage_id.clone()).collect::<Vec<_>>();
        let paths = batch.iter().map(|artifact| artifact.relative_path.clone()).collect::<Vec<_>>();
        let start = batch_index * BATCH_SIZE;
        let batch_contents = contents[start..start + batch.len()].to_vec();
        let batch_sizes = sizes[start..start + batch.len()].to_vec();
        sqlx::query(
            "INSERT INTO public.scarlett_api_blobs (hash,content,size) \
             SELECT hash,content,size FROM UNNEST($1::text[],$2::bytea[],$3::bigint[]) \
             AS b(hash,content,size) ON CONFLICT (hash) DO NOTHING",
        )
        .bind(&hashes)
        .bind(&batch_contents)
        .bind(&batch_sizes)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_blob_owners (run_id,hash) \
             SELECT run_id,hash FROM UNNEST($1::uuid[],$2::text[]) AS o(run_id,hash) \
             ON CONFLICT (run_id,hash) DO NOTHING",
        )
        .bind(&run_ids)
        .bind(&hashes)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_artifact_captures (run_id,hash,content,size) \
             SELECT run_id,hash,content,size FROM UNNEST($1::uuid[],$2::text[],$3::bytea[],$4::bigint[]) \
             AS c(run_id,hash,content,size) ON CONFLICT (run_id,hash) DO NOTHING",
        )
        .bind(&run_ids)
        .bind(&hashes)
        .bind(&batch_contents)
        .bind(&batch_sizes)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_artifact_objects \
             (run_id,stage_id,retry,relative_path,content,size) \
             SELECT run_id,stage_id,0,path,content,size \
             FROM UNNEST($1::uuid[],$2::text[],$3::text[],$4::bytea[],$5::bigint[]) \
             AS a(run_id,stage_id,path,content,size) ON CONFLICT (run_id,stage_id,retry,relative_path) DO NOTHING",
        )
        .bind(&run_ids)
        .bind(&stage_ids)
        .bind(&paths)
        .bind(&batch_contents)
        .bind(&batch_sizes)
        .execute(&mut **tx)
        .await?;
        sqlx::query(
            "INSERT INTO public.scarlett_api_blob_captures \
             (run_id,stage_id,retry,relative_path,hash,size,source) \
             SELECT run_id,stage_id,0,path,hash,size,'blob' \
             FROM UNNEST($1::uuid[],$2::text[],$3::text[],$4::text[],$5::bigint[]) \
             AS c(run_id,stage_id,path,hash,size) \
             ON CONFLICT (run_id,stage_id,retry,relative_path) DO NOTHING",
        )
        .bind(&run_ids)
        .bind(&stage_ids)
        .bind(&paths)
        .bind(&hashes)
        .bind(&batch_sizes)
        .execute(&mut **tx)
        .await?;
    }
    Ok(artifacts)
}

async fn seed_costs(
    tx: &mut Transaction<'_, Postgres>,
    projects: &[Project],
    runs: &[Run],
    org_id: &str,
) -> Result<Vec<Cost>, sqlx::Error> {
    let costs = (0..ROWS_PER_TABLE)
        .map(|index| Cost {
            idem_key: text("cost", index),
            run_id: runs[index].id.to_string(),
            project_id: scoped_project(projects, index),
            cost_usd: 0.000_001 * (index as f64 % 100.0 + 1.0),
        })
        .collect::<Vec<_>>();
    for batch in costs.chunks(BATCH_SIZE) {
        let keys = batch.iter().map(|cost| cost.idem_key.clone()).collect::<Vec<_>>();
        let run_ids = batch.iter().map(|cost| cost.run_id.clone()).collect::<Vec<_>>();
        let project_text = batch.iter().map(|cost| cost.project_id.to_string()).collect::<Vec<_>>();
        let orgs = vec![org_id.to_owned(); batch.len()];
        let amounts = batch.iter().map(|cost| cost.cost_usd).collect::<Vec<_>>();
        sqlx::query(
            "INSERT INTO scarlett.event \
             (idem_key,kind,at,org_id,factory_project_id,run_id,role,attempt,outcome,model,tokens,cost_usd,detail) \
             SELECT key,'run_end',now(),org,project,run_id,'assistant',1,'complete','fixture',100,\
             amount::float8::numeric,'{}' \
             FROM UNNEST($1::text[],$2::text[],$3::text[],$4::text[],$5::double precision[]) \
             AS c(key,run_id,org,project,amount) ON CONFLICT (idem_key) DO NOTHING",
        )
        .bind(&keys)
        .bind(&run_ids)
        .bind(&orgs)
        .bind(&project_text)
        .bind(&amounts)
        .execute(&mut **tx)
        .await?;
    }
    Ok(costs)
}

impl Fixture {
    pub async fn seed(pool: &PgPool) -> Result<Self, sqlx::Error> {
        let shard = install(pool).await?;
        let mut tx = pool.begin().await?;
        let projects = seed_projects(&mut tx, ORG_ID).await?;
        let agents = seed_agents(&mut tx, &projects, ORG_ID).await?;
        let (resources, threads, messages) =
            seed_resources_threads_messages(&mut tx, &projects, ORG_ID).await?;
        let datasets = seed_datasets(&mut tx, &projects, ORG_ID).await?;
        let (runs, run_records) = seed_runs(&mut tx, &projects, ORG_ID, shard).await?;
        let (workflow_runs, workflow_events) =
            seed_workflows(&mut tx, &projects, &resources, &threads).await?;
        let (schedules, schedule_triggers) =
            seed_schedules(&mut tx, &projects, &agents, &runs, ORG_ID).await?;
        let traces = seed_traces(&mut tx, &projects, &threads, &runs, ORG_ID).await?;
        let scores = seed_scores(&mut tx, &projects, &traces, &runs, ORG_ID).await?;
        let artifacts = seed_artifacts(&mut tx, &runs).await?;
        let costs = seed_costs(&mut tx, &projects, &runs, ORG_ID).await?;
        tx.commit().await?;
        Ok(Self {
            pool: pool.clone(),
            shard,
            org_id: ORG_ID.to_owned(),
            projects,
            agents,
            resources,
            threads,
            messages,
            datasets,
            runs,
            run_records,
            workflow_runs,
            workflow_events,
            schedules,
            schedule_triggers,
            traces,
            scores,
            artifacts,
            costs,
        })
    }
}

async fn seed_schedules(
    tx: &mut Transaction<'_, Postgres>,
    projects: &[Project],
    agents: &[Agent],
    runs: &[Run],
    org_id: &str,
) -> Result<(Vec<Schedule>, Vec<ScheduleTrigger>), sqlx::Error> {
    let schedules = (0..ROWS_PER_TABLE)
        .map(|index| Schedule {
            id: text("schedule", index),
            agent_id: agents[index].id.clone(),
            project_id: scoped_project(projects, index),
        })
        .collect::<Vec<_>>();
    let schedule_triggers = (0..ROWS_PER_TABLE)
        .map(|index| ScheduleTrigger {
            id: text("schedule-trigger", index),
            schedule_id: schedules[index].id.clone(),
            run_id: runs[index].id.to_string(),
            project_id: schedules[index].project_id,
        })
        .collect::<Vec<_>>();
    for batch in schedules.chunks(BATCH_SIZE) {
        let ids = batch.iter().map(|schedule| schedule.id.clone()).collect::<Vec<_>>();
        let agent_ids = batch.iter().map(|schedule| schedule.agent_id.clone()).collect::<Vec<_>>();
        let project_ids = batch.iter().map(|schedule| schedule.project_id).collect::<Vec<_>>();
        let orgs = vec![org_id.to_owned(); batch.len()];
        let targets = batch
            .iter()
            .map(|schedule| format!("{{\"type\":\"agent\",\"agentId\":\"{}\"}}", schedule.agent_id))
            .collect::<Vec<_>>();
        sqlx::query(
            "INSERT INTO public.scarlett_schedules \
             (id,target,cron,timezone,status,next_fire_at,last_fire_at,last_run_id,created_at,updated_at,\
             metadata,owner_type,owner_id,run_at,end_at,org_id,project_id,claim_id,claimed_at) \
             SELECT id,target::jsonb,'0 0 * * *','UTC','paused',$1,NULL,NULL,0,0,'{}','agent',agent_id,NULL,NULL,\
             org,project,NULL,NULL \
             FROM UNNEST($2::text[],$3::text[],$4::text[],$5::text[],$6::uuid[]) \
             AS s(id,target,agent_id,org,project) ON CONFLICT (id) DO NOTHING",
        )
        .bind(FAR_FUTURE_MS)
        .bind(&ids)
        .bind(&targets)
        .bind(&agent_ids)
        .bind(&orgs)
        .bind(&project_ids)
        .execute(&mut **tx)
        .await?;
    }
    for batch in schedule_triggers.chunks(BATCH_SIZE) {
        let ids = batch.iter().map(|trigger| trigger.id.clone()).collect::<Vec<_>>();
        let schedule_ids = batch.iter().map(|trigger| trigger.schedule_id.clone()).collect::<Vec<_>>();
        let run_ids = batch.iter().map(|trigger| trigger.run_id.clone()).collect::<Vec<_>>();
        let project_ids = batch.iter().map(|trigger| trigger.project_id).collect::<Vec<_>>();
        let orgs = vec![org_id.to_owned(); batch.len()];
        let claims = batch.iter().map(|trigger| trigger.id.clone()).collect::<Vec<_>>();
        sqlx::query(
            "INSERT INTO public.scarlett_schedule_triggers \
             (id,schedule_id,run_id,scheduled_fire_at,actual_fire_at,outcome,error,trigger_kind,\
             parent_trigger_id,metadata,org_id,project_id,claim_id) \
             SELECT id,schedule_id,run_id,0,0,'succeeded',NULL,'schedule-fire',NULL,'{}',org,project,claim \
             FROM UNNEST($1::text[],$2::text[],$3::text[],$4::text[],$5::text[],$6::uuid[]) \
             AS t(id,schedule_id,run_id,claim,org,project) \
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(&ids)
        .bind(&schedule_ids)
        .bind(&run_ids)
        .bind(&claims)
        .bind(&orgs)
        .bind(&project_ids)
        .execute(&mut **tx)
        .await?;
    }
    Ok((schedules, schedule_triggers))
}
