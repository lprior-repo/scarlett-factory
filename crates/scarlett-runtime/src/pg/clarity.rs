use scarlett_core::clarity::{self, Bead, Choice, Command, Conversation, Draft, Effect, Inquiry, Invalid, Message, Resolution, Session, Specification, Update};
use serde_json::{Value, json};
use sqlx::{PgConnection, types::Json};
use uuid::Uuid;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Invalid(#[from] Invalid),
    #[error("Reload the interview. Its revision or approval state changed.")]
    Stale,
    #[error("Interview not found.")]
    Missing,
    #[error("Work board or planning runner unavailable.")]
    Board,
    #[error("Could not store the interview.")]
    Storage(#[from] sqlx::Error),
}

type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy)]
pub struct Owner<'a> {
    pub org: &'a str,
    pub project: &'a str,
    pub user: &'a str,
    pub projects: Option<&'a [Uuid]>,
}

fn parse(id: &str) -> Result<Uuid> {
    Uuid::parse_str(id).map_err(|_| Invalid("Use a valid interview ID.").into())
}

impl Owner<'_> {
    pub async fn apply(&self, db: &mut PgConnection, command: Command) -> Result<bool> {
        match command {
            Command::Ask { topic } => self.ask(db, topic).await?,
            Command::Save { id, revision, draft } => self.save(db, parse(&id)?, revision, draft, false).await?,
            Command::Review { id, revision, draft } => self.save(db, parse(&id)?, revision, draft, true).await?,
            Command::Approve { id, revision } => return self.approve(db, parse(&id)?, revision).await,
            Command::Answer { id, revision, decision, answer } => {
                let id = parse(&id)?;
                let mut spec = self.accepted(db, id, revision).await?;
                let (clause, Json(choice)): (i32, Json<Choice>) = sqlx::query_as(
                    "SELECT clause,choice FROM clarity_decisions WHERE org_id=$1 AND factory_project_id=$2
                     AND interview_id=$3 AND id=$4 AND resolution->>'state'='needs_owner' FOR UPDATE")
                    .bind(self.org).bind(self.project).bind(id).bind(&decision).fetch_optional(&mut *db).await?.ok_or(Error::Stale)?;
                self.decide(db, &mut spec, Change { id, clause, decision, choice, answer: Some(answer) }).await?;
                self.publish(db, id, &spec).await?;
                return Ok(true);
            }
            Command::Discover { id, revision, clause, choice } => {
                let id = parse(&id)?;
                let mut spec = self.accepted(db, id, revision).await?;
                let clause = i32::try_from(clause).map_err(|_| Invalid("Invalid work clause."))?;
                let decision = Uuid::new_v4().to_string();
                self.decide(db, &mut spec, Change { id, clause, decision, choice, answer: None }).await?;
                self.publish(db, id, &spec).await?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn save(&self, db: &mut PgConnection, id: Uuid, revision: i32, draft: Draft, review: bool) -> Result<()> {
        draft.bounded()?;
        let spec = if review { Some(Json(draft.review()?)) } else { None };
        let sql = if revision == 0 {
            "INSERT INTO clarity_interviews (org_id,factory_project_id,owner_id,id,draft,readback,revision)
             VALUES ($1,$2,$3,$4,$5,$6,$7::integer+1) ON CONFLICT DO NOTHING"
        } else {
            "UPDATE clarity_interviews SET draft=$5,readback=$6,revision=revision+1,updated_at=clock_timestamp()
             WHERE org_id=$1 AND factory_project_id=$2 AND owner_id=$3 AND id=$4 AND revision=$7 AND approved_at IS NULL"
        };
        let rows = sqlx::query(sql).bind(self.org).bind(self.project).bind(self.user).bind(id)
            .bind(Json(draft)).bind(spec).bind(revision).execute(db).await?.rows_affected();
        if rows == 1 { Ok(()) } else { Err(Error::Stale) }
    }

    async fn locked(&self, db: &mut PgConnection, id: Uuid) -> Result<(i32, bool, Json<Specification>)> {
        sqlx::query_as("SELECT revision,approved_at IS NOT NULL,readback FROM clarity_interviews
            WHERE org_id=$1 AND factory_project_id=$2 AND owner_id=$3 AND id=$4 AND readback IS NOT NULL FOR UPDATE")
            .bind(self.org).bind(self.project).bind(self.user).bind(id).fetch_optional(db).await?.ok_or(Error::Stale)
    }

    async fn accepted(&self, db: &mut PgConnection, id: Uuid, revision: i32) -> Result<Specification> {
        let (stored, approved, Json(mut spec)) = self.locked(db, id).await?;
        if !approved || stored != revision { return Err(Error::Stale); }
        spec.contract.version = spec.contract.version.checked_add(1).ok_or(Error::Stale)?;
        Ok(spec)
    }

    async fn publish(&self, db: &mut PgConnection, id: Uuid, spec: &Specification) -> Result<()> {
        spec.contract.validate().map_err(Invalid)?;
        sqlx::query("UPDATE clarity_interviews SET readback=$5,approved_at=coalesce(approved_at,now()),
            revision=revision+1,updated_at=clock_timestamp() WHERE org_id=$1 AND factory_project_id=$2 AND owner_id=$3 AND id=$4")
            .bind(self.org).bind(self.project).bind(self.user).bind(id).bind(Json(spec)).execute(db).await?;
        Ok(())
    }

    async fn approve(&self, db: &mut PgConnection, id: Uuid, revision: i32) -> Result<bool> {
        let (stored, approved, Json(mut spec)) = self.locked(db, id).await?;
        if approved { return Ok(false); }
        if stored != revision { return Err(Error::Stale); }
        spec.contract.accept().map_err(Invalid)?;
        let stage: String = sqlx::query_scalar("SELECT phase_key FROM board_phases WHERE org_id=$1 AND factory_project_id=$2
            AND board_key='work' AND (CASE WHEN $3 THEN kind='working' AND runner->>'skill'='factory-plan'
            AND coalesce(runner->>'context','work')='work' ELSE kind='resting' END) ORDER BY position,phase_key LIMIT 1 FOR SHARE")
            .bind(self.org).bind(self.project).bind(spec.unattended).fetch_optional(&mut *db).await?.ok_or(Error::Board)?;
        let mut choices = Vec::new();
        for bead in &spec.work {
            self.file(db, id, &stage, &spec, bead).await?;
            if let Some(choice) = &bead.choice {
                let clause = i32::try_from(bead.clause).map_err(|_| Error::Stale)?;
                choices.push(Change { id, clause, decision: format!("choice-{clause}"), choice: choice.clone(), answer: None });
            }
        }
        for choice in choices { self.decide(db, &mut spec, choice).await?; }
        self.publish(db, id, &spec).await?;
        Ok(true)
    }

    async fn file(&self, db: &mut PgConnection, id: Uuid, stage: &str, spec: &Specification, bead: &Bead) -> Result<()> {
        let clause = i32::try_from(bead.clause).map_err(|_| Error::Stale)?;
        let requirement = &spec.contract.clauses.iter().find(|c| c.number == bead.clause).ok_or(Error::Stale)?.requirement;
        let title: String = requirement.chars().take(160).map(|c| if c.is_whitespace() { ' ' } else { c }).collect();
        let mut description = format!("Approved clause {clause}: {requirement}\nKey result: {} / {} must pass.\n", bead.check.package, bead.check.target);
        for c in spec.contract.clauses.iter().skip(spec.work.len()) {
            description.push_str(&format!("{}. {}\n", c.number, c.requirement));
        }
        let mut meta = json!({"interviewId": id.to_string(), "clause": requirement, "clauseNumber": clause,
            "executableSpec":bead.check,"dependsOnClauses":bead.depends_on,"hypothesis":requirement,
            "flowItem":"feature","planType":"planned","language":"rust","size":"small","startTier":"smart",
            "description":description,"authorTrusted":true});
        if let Some(delta) = bead.expected_delta {
            meta["objectiveId"] = json!(bead.objective);
            meta["keyResultId"] = json!(bead.key_result);
            meta["expectedDelta"] = json!(delta);
        }
        let work = Uuid::new_v4();
        let card = Uuid::new_v4();
        sqlx::query("INSERT INTO factory_work_items (id,org_id,factory_project_id,title,description,created_at,updated_at)
             VALUES ($1,$2,$3,$4,$5,now(),now())")
            .bind(work).bind(self.org).bind(self.project).bind(title).bind(description).execute(&mut *db).await?;
        sqlx::query("INSERT INTO factory_board_items (id,org_id,factory_project_id,work_item_id,board,stages,stage_history,
            sessions,metadata,revision,created_by,created_at,updated_at,changed_at)
            VALUES ($1,$2,$3,$4,'work',jsonb_build_array($5::text),jsonb_build_array(jsonb_build_object('stage',$5::text,
            'enteredAt',date_trunc('milliseconds',now()),'by',$6::text)),'{}',$7,1,$6,now(),now(),now())")
            .bind(card).bind(self.org).bind(self.project).bind(work.to_string()).bind(stage).bind(self.user).bind(meta)
            .execute(&mut *db).await?;
        let card = card.to_string();
        if spec.unattended { self.queue_plan(db, &card).await?; }
        let parents = bead.depends_on.iter().map(|&v| i32::try_from(v)).collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|_| Error::Stale)?;
        sqlx::query("INSERT INTO clarity_work (org_id,factory_project_id,interview_id,clause,card_id,work_item_id,depends_on,acceptance_check)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8)")
            .bind(self.org).bind(self.project).bind(id).bind(clause).bind(card).bind(work.to_string())
            .bind(parents).bind(Json(&bead.check)).execute(db).await?;
        Ok(())
    }

    async fn queue_plan(&self, db: &mut PgConnection, card: &str) -> Result<()> {
        use crate::adapters::work_plan_admission::{self, Decision};
        let identity = format!("clarity:{card}:plan");
        let decision = json!({"type":"invokeSkill","role":"work","skillName":"factory-plan"});
        let result = json!({"status":"accepted","itemId":card,"revision":1,"decisions":[&decision]});
        let evaluation: String = sqlx::query_scalar("WITH ingress AS (
            INSERT INTO factory_rule_ingress (id,org_id,factory_project_id,identity,result,created_at)
            VALUES (gen_random_uuid(),$1,$2,$3,$4,now()) RETURNING id)
            INSERT INTO factory_rule_evaluations (id,ingress_id,created_at)
            SELECT gen_random_uuid(),id::text,now() FROM ingress RETURNING id::text")
            .bind(self.org).bind(self.project).bind(&identity).bind(result).fetch_one(&mut *db).await?;
        let decision_id = work_plan_admission::insert(db, Decision {
            org:self.org, project:self.project, evaluation:&evaluation, work_item:Some(card), identity:&identity,
            source:None, chain:&json!([]), actor:Some(&json!({"type":"human","id":self.user})), decision:&decision,
            status:"pending", now:chrono::Utc::now(), completed:false,
        }).await?;
        let admitted: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM factory_deferred_decisions
            WHERE org_id=$1 AND factory_project_id=$2 AND id=$3::uuid AND status='pending')")
            .bind(self.org).bind(self.project).bind(decision_id).fetch_one(db).await?;
        if !admitted { return Err(Invalid("Planning refused. Check the goal, key result, movement and budget, or file without unattended planning.").into()); }
        Ok(())
    }

    async fn decide(&self, db: &mut PgConnection, spec: &mut Specification, change: Change) -> Result<()> {
        let Change { id, clause, decision, choice, answer } = change;
        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM clarity_decisions WHERE org_id=$1 AND factory_project_id=$2 AND interview_id=$3")
            .bind(self.org).bind(self.project).bind(id).fetch_one(&mut *db).await?;
        if answer.is_none() && count >= 48 { return Err(Invalid("This interview already has 48 decisions.").into()); }
        let (card, mut prior, merged): (String, Value, bool) = sqlx::query_as(
            "SELECT w.card_id,coalesce(c.metadata->'openDecisions','[]'),EXISTS(SELECT 1 FROM factory_work_item_landings l
               WHERE l.org_id=w.org_id AND l.factory_project_id=w.factory_project_id AND l.work_item_id=w.work_item_id)
             FROM clarity_work w JOIN factory_board_items c ON c.org_id=w.org_id AND c.factory_project_id=w.factory_project_id
               AND c.id::text=w.card_id AND c.work_item_id=w.work_item_id
             WHERE w.org_id=$1 AND w.factory_project_id=$2 AND w.interview_id=$3 AND w.clause=$4 FOR UPDATE OF c")
            .bind(self.org).bind(self.project).bind(id).bind(clause).fetch_optional(&mut *db).await?.ok_or(Error::Missing)?;
        sqlx::query("SELECT pg_advisory_xact_lock(factory_planning_item_lock($1,$2,$3))")
            .bind(self.org).bind(self.project).bind(&card).execute(&mut *db).await?;
        if answer.is_some() {
            let entries = prior.as_array_mut().ok_or(Error::Stale)?;
            let position = entries.iter().position(|d| d["id"] == decision && d["status"] == "needs_owner")
                .ok_or(Error::Stale)?;
            entries.remove(position);
        }
        let update = choice.records(&decision, &card, &prior, answer.as_deref())?;
        let resolution = match answer {
            Some(answer) => {
                let number = clarity::append(&mut spec.contract, format!("Work {clause} · {}: {}", choice.question, answer.trim()))?;
                Resolution::Answered { number, answer }
            }
            None if choice.effect == Effect::Routine => {
                let number = clarity::append(&mut spec.contract, format!("Work {clause} · {}: {}", choice.question, choice.default))?;
                Resolution::Defaulted { number, answer: choice.default.clone() }
            }
            None => Resolution::NeedsOwner,
        };
        sqlx::query("INSERT INTO clarity_decisions (org_id,factory_project_id,interview_id,clause,id,choice,resolution,escape)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT (org_id,factory_project_id,interview_id,id)
            DO UPDATE SET resolution=excluded.resolution")
            .bind(self.org).bind(self.project).bind(id).bind(clause).bind(decision).bind(Json(choice))
            .bind(Json(resolution)).bind(merged).execute(&mut *db).await?;
        sqlx::query("UPDATE factory_board_items SET metadata=metadata || $4::jsonb,revision=revision+1,
            updated_at=now(),changed_at=clock_timestamp() WHERE org_id=$1 AND factory_project_id=$2 AND id=$3::uuid")
            .bind(self.org).bind(self.project).bind(card).bind(update).execute(db).await?;
        Ok(())
    }

    pub async fn view(&self, db: &mut PgConnection, selected: Option<&str>) -> Result<Conversation> {
        let selected = selected.map(parse).transpose()?;
        let sessions = sqlx::query_scalar::<_, Json<Session>>("SELECT jsonb_build_object('id',i.id,'revision',i.revision,
            'draft',i.draft,'readback',i.readback,'links',coalesce((SELECT jsonb_agg(jsonb_build_object('clause',w.clause,
            'card',w.card_id,'work_item',w.work_item_id,'waiting',clarity_waiting(w.org_id,w.factory_project_id,w.card_id),
            'merged',EXISTS(SELECT 1 FROM factory_work_item_landings l WHERE l.org_id=w.org_id
              AND l.factory_project_id=w.factory_project_id AND l.work_item_id=w.work_item_id)) ORDER BY w.clause)
            FROM clarity_work w WHERE w.org_id=i.org_id AND w.factory_project_id=i.factory_project_id AND w.interview_id=i.id),'[]'),
            'decisions',coalesce((SELECT jsonb_agg(jsonb_build_object('id',d.id,'clause',d.clause,'choice',d.choice,
              'resolution',d.resolution,'escape',d.escape) ORDER BY d.created_at,d.id) FROM clarity_decisions d
              WHERE d.org_id=i.org_id AND d.factory_project_id=i.factory_project_id AND d.interview_id=i.id),'[]'))
            FROM clarity_interviews i WHERE org_id=$1 AND factory_project_id=$2 AND owner_id=$3
            ORDER BY (i.id=$4::uuid) DESC,updated_at DESC,id LIMIT 8")
            .bind(self.org).bind(self.project).bind(self.user).bind(selected).fetch_all(&mut *db).await?
            .into_iter().map(|Json(s)| s).collect();
        let messages = sqlx::query_scalar::<_, Json<Message>>("WITH visible AS (SELECT id::text AS project FROM projects
            WHERE org_id=$1 AND created_by=$2 AND ($3::uuid[] IS NULL OR id=ANY($3)))
            SELECT jsonb_build_object('id',m.id,'topic',m.topic,'at',m.asked_at,'links',coalesce((SELECT jsonb_agg(entry ORDER BY n)
            FROM jsonb_array_elements(m.links) WITH ORDINALITY AS x(entry,n) JOIN visible v ON v.project=entry->>'project'),'[]'))
            FROM clarity_messages m JOIN visible v ON v.project=m.factory_project_id WHERE m.org_id=$1 AND m.owner_id=$2
            ORDER BY m.asked_at DESC,m.id LIMIT 12")
            .bind(self.org).bind(self.user).bind(self.projects).fetch_all(db).await?.into_iter().map(|Json(m)| m).collect();
        Ok(Conversation { sessions, messages })
    }

    async fn ask(&self, db: &mut PgConnection, topic: Inquiry) -> Result<()> {
        let items = sqlx::query_as::<_,(String,String,String,String)>("WITH facts AS (
            SELECT c.factory_project_id AS project,c.id::text AS card,left(w.title,160) AS title,c.changed_at,
            coalesce(c.stages->>0,'unassigned') AS stage,
            (EXISTS(SELECT 1 FROM clarity_work cw JOIN clarity_decisions d USING(org_id,factory_project_id,interview_id,clause)
              WHERE cw.org_id=c.org_id AND cw.factory_project_id=c.factory_project_id AND cw.card_id=c.id::text
                AND d.resolution->>'state'='needs_owner') OR EXISTS(SELECT 1 FROM factory_deferred_decisions f
              WHERE f.org_id=c.org_id AND f.factory_project_id=c.factory_project_id AND f.work_item_id=c.id::text AND f.status='proposed')) AS needed,
            (clarity_waiting(c.org_id,c.factory_project_id,c.id::text) OR EXISTS(SELECT 1 FROM factory_planning_deferrals f
              WHERE f.org_id=c.org_id AND f.factory_project_id=c.factory_project_id AND f.work_item_id=c.id::text AND f.ended_at IS NULL
              AND (f.until_date IS NULL OR f.until_date>(now() AT TIME ZONE 'UTC')::date)) OR EXISTS(SELECT 1 FROM factory_deferred_decisions f
              WHERE f.org_id=c.org_id AND f.factory_project_id=c.factory_project_id AND f.work_item_id=c.id::text AND f.status='failed')) AS blocked
            FROM projects p JOIN factory_board_items c ON p.org_id=c.org_id AND p.id::text=c.factory_project_id
            JOIN factory_work_items w ON w.org_id=c.org_id AND w.factory_project_id=c.factory_project_id AND w.id::text=c.work_item_id
            WHERE p.org_id=$1 AND p.created_by=$2 AND ($3::uuid[] IS NULL OR p.id=ANY($3)) AND c.board='work')
            SELECT project,card,title,CASE WHEN needed THEN 'Needs owner' WHEN blocked THEN 'Blocked' ELSE stage END
            FROM facts WHERE $4 OR needed OR ($5 AND (blocked OR stage='blocked')) ORDER BY changed_at DESC,card LIMIT 24")
            .bind(self.org).bind(self.user).bind(self.projects).bind(topic==Inquiry::Changes).bind(topic==Inquiry::Blocked)
            .fetch_all(&mut *db).await?;
        let updates: Vec<_> = items.into_iter().map(|(project,card,title,status)| Update { project,card,title,status }).collect();
        sqlx::query("INSERT INTO clarity_messages (org_id,factory_project_id,owner_id,topic,links) VALUES ($1,$2,$3,$4,$5)")
            .bind(self.org).bind(self.project).bind(self.user).bind(Json(topic)).bind(Json(updates)).execute(db).await?;
        Ok(())
    }
}

struct Change {
    id: Uuid,
    clause: i32,
    decision: String,
    choice: Choice,
    answer: Option<String>,
}
