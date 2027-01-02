use axum::{
    extract::Request,
    http::{HeaderMap, Method, StatusCode},
    response::Response,
};
use serde_json::{Map, Value, json};
use sqlx::PgPool;

use super::super::factory_scarlett_api_responses::compose::SCOPE_KEY;
use super::super::{native_json, native_raw_json};
use super::kind::Kind;
use super::problem::Problem;
use super::scope::Scope;
use super::store::{self, NewVersion, changed_fields};
use super::validate::{self, Write};
use super::{body, listing, query};

pub(super) enum Reply {
    Json(Value),
    Stream(axum::body::Body),
    NotAllowed,
    NoRoute,
}

impl Reply {
    pub(super) fn respond(self, headers: &HeaderMap) -> Response {
        match self {
            Self::Json(value) => native_json(StatusCode::OK, value, headers),
            Self::Stream(body) => native_raw_json(StatusCode::OK, body, headers),
            Self::NotAllowed => native_json(
                StatusCode::METHOD_NOT_ALLOWED,
                json!({"error": "Method Not Allowed"}),
                headers,
            ),
            Self::NoRoute => super::super::factory_route_registry::not_found(headers),
        }
    }
}

pub(super) struct Call<'a> {
    pub(super) pool: &'a PgPool,
    pub(super) kind: Kind,
    pub(super) scope: Scope,
}

fn slug(name: &str) -> String {
    let lowered = name.to_lowercase();
    lowered
        .split(|character: char| !character.is_ascii_lowercase() && !character.is_ascii_digit())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

impl Call<'_> {
    pub(super) async fn dispatch(
        &self,
        segments: &[&str],
        request: Request,
    ) -> Result<Reply, Problem> {
        let method = request.method().clone();
        let search = request.uri().query().map(str::to_owned);
        let search = search.as_deref();
        match (segments, method) {
            ([], Method::GET) => {
                let query = query::list(self.kind, search)?;
                listing::resources(self.pool, self.kind, &self.scope, &query)
                    .await
                    .map(Reply::Stream)
            }
            ([], Method::POST) => self.create(request).await,
            ([id], Method::GET) => self.get(id, query::resolution(search)?).await,
            ([id], Method::PATCH) => self.update(id, request).await,
            ([id], Method::DELETE) => {
                body::read(request).await?;
                self.delete(id).await
            }
            ([id, "versions"], Method::GET) => {
                let (page, order) = query::version_list(search)?;
                listing::versions(self.pool, self.kind, &self.scope, id, page, order)
                    .await
                    .map(Reply::Stream)
            }
            ([id, "versions"], Method::POST) => self.create_version(id, request).await,
            ([id, "versions", "compare"], Method::GET) => {
                let (from, to) = query::comparison(search)?;
                self.compare(id, &from, &to).await
            }
            ([id, "versions", version], Method::GET) => self.get_version(id, version).await,
            ([id, "versions", version], Method::DELETE) => {
                body::read(request).await?;
                self.delete_version(id, version).await
            }
            ([id, "versions", version, "activate"], Method::POST) => {
                body::read(request).await?;
                self.activate(id, version).await
            }
            ([id, "versions", version, "restore"], Method::POST) => {
                body::read(request).await?;
                self.restore(id, version).await
            }
            ([] | [_] | [_, "versions"] | [_, "versions", _], _)
            | ([_, "versions", _, "activate" | "restore"], _) => Ok(Reply::NotAllowed),
            _ => Ok(Reply::NoRoute),
        }
    }

    fn stamped(&self, metadata: Option<Map<String, Value>>) -> Option<Value> {
        if self.kind == Kind::Prompt {
            let mut metadata = metadata.unwrap_or_default();
            metadata.insert(
                SCOPE_KEY.to_owned(),
                Value::String(self.scope.conversation.clone()),
            );
            Some(Value::Object(metadata))
        } else {
            metadata.map(Value::Object)
        }
    }

    async fn lock(
        &self,
        transaction: &mut sqlx::PgConnection,
        id: &str,
    ) -> Result<store::Parent, Problem> {
        store::lock_parent(transaction, self.kind, &self.scope, id)
            .await?
            .ok_or_else(|| Problem::MissingParent(self.kind, id.to_owned()))
    }

    async fn create(&self, request: Request) -> Result<Reply, Problem> {
        let body = body::read(request).await?;
        let config =
            validate::config(self.kind, Write::Create, body.as_ref()).map_err(Problem::Body)?;
        let Value::Object(mut config) = config else {
            return Err(Problem::Underivable(self.kind));
        };
        let id = match config.remove("id") {
            Some(Value::String(id)) if !id.is_empty() => id,
            _ => slug(config["name"].as_str().unwrap_or_default()),
        };
        if id.is_empty() {
            return Err(Problem::Underivable(self.kind));
        }
        let author = config.remove("authorId");
        let metadata = self.stamped(take_record(&mut config, "metadata"));
        let mut transaction = self.pool.begin().await?;
        store::insert_parent(
            &mut transaction,
            self.kind,
            &self.scope,
            &id,
            author.as_ref().and_then(Value::as_str),
            metadata.as_ref(),
        )
        .await?;
        let changed = self
            .kind
            .fields()
            .iter()
            .map(|field| (*field).to_owned())
            .collect::<Vec<_>>();
        store::append_version(
            &mut transaction,
            self.kind,
            &self.scope,
            &id,
            None,
            &NewVersion {
                config: &config,
                changed: &changed,
                message: Some("Initial version"),
            },
        )
        .await?;
        self.finish_draft(transaction, &id).await
    }

    async fn finish_draft(
        &self,
        mut transaction: sqlx::Transaction<'static, sqlx::Postgres>,
        id: &str,
    ) -> Result<Reply, Problem> {
        let resolved =
            store::get_resolved(&mut transaction, self.kind, &self.scope, id, true).await?;
        transaction.commit().await?;
        Ok(Reply::Json(resolved))
    }

    async fn get(&self, id: &str, status: &str) -> Result<Reply, Problem> {
        let mut connection = self.pool.acquire().await?;
        store::get_resolved(
            &mut connection,
            self.kind,
            &self.scope,
            id,
            status == "draft",
        )
        .await
        .map(Reply::Json)
    }

    async fn update(&self, id: &str, request: Request) -> Result<Reply, Problem> {
        let body = body::read(request).await?;
        let patch =
            validate::config(self.kind, Write::Update, body.as_ref()).map_err(Problem::Body)?;
        let Value::Object(mut patch) = patch else {
            return Err(Problem::MissingResource(self.kind, id.to_owned()));
        };
        let author = patch.remove("authorId");
        let metadata = take_record(&mut patch, "metadata");
        let mut transaction = self.pool.begin().await?;
        let parent = store::lock_parent(&mut transaction, self.kind, &self.scope, id)
            .await?
            .ok_or_else(|| Problem::MissingResource(self.kind, id.to_owned()))?;
        let metadata = metadata.and_then(|changes| {
            let mut merged = match parent.metadata {
                Some(Value::Object(current)) => current,
                _ => Map::new(),
            };
            merged.extend(changes);
            self.stamped(Some(merged))
        });
        store::touch_parent(
            &mut transaction,
            self.kind,
            &self.scope,
            id,
            author.as_ref().and_then(Value::as_str),
            metadata.as_ref(),
        )
        .await?;
        if !patch.is_empty() {
            let latest =
                store::latest_version(&mut transaction, self.kind, &self.scope, id).await?;
            let previous = latest.map(|version| version.config(self.kind.fields()));
            let changed = changed_fields(self.kind.fields(), previous.as_ref(), &patch);
            if !changed.is_empty() {
                let mut config = previous.unwrap_or_default();
                config.extend(patch);
                store::append_version(
                    &mut transaction,
                    self.kind,
                    &self.scope,
                    id,
                    parent.active.as_deref(),
                    &NewVersion {
                        config: &config,
                        changed: &changed,
                        message: Some("Auto-saved after edit"),
                    },
                )
                .await?;
            }
        }
        self.finish_draft(transaction, id).await
    }

    async fn delete(&self, id: &str) -> Result<Reply, Problem> {
        let mut transaction = self.pool.begin().await?;
        store::delete_parent(&mut transaction, self.kind, &self.scope, id).await?;
        transaction.commit().await?;
        Ok(Reply::Json(json!({
            "success": true,
            "message": format!("{} {id} deleted successfully", self.kind.title())
        })))
    }

    async fn create_version(&self, id: &str, request: Request) -> Result<Reply, Problem> {
        let body = body::read(request).await?;
        let message = validate::change_message(body.as_ref()).map_err(Problem::Body)?;
        let mut transaction = self.pool.begin().await?;
        let parent = self.lock(&mut transaction, id).await?;
        let latest = store::latest_version(&mut transaction, self.kind, &self.scope, id).await?;
        let config = match parent.active.as_deref() {
            Some(active) => {
                match store::get_version(&mut transaction, self.kind, &self.scope, id, active).await
                {
                    Ok(version) => version.config(self.kind.snapshot_fields()),
                    Err(Problem::MissingVersion(_) | Problem::ForeignVersion(..)) => Map::new(),
                    Err(problem) => return Err(problem),
                }
            }
            None => latest
                .as_ref()
                .map(|version| version.config(self.kind.snapshot_fields()))
                .unwrap_or_default(),
        };
        let created = self
            .append_snapshot(
                &mut transaction,
                id,
                parent.active.as_deref(),
                latest.as_ref(),
                &config,
                message.as_deref(),
            )
            .await?;
        transaction.commit().await?;
        Ok(Reply::Json(created.record))
    }

    async fn append_snapshot(
        &self,
        transaction: &mut sqlx::PgConnection,
        id: &str,
        active: Option<&str>,
        latest: Option<&store::Version>,
        config: &Map<String, Value>,
        message: Option<&str>,
    ) -> Result<store::Version, Problem> {
        let fields = self.kind.snapshot_fields();
        let previous = latest.map(|version| version.config(fields));
        let changed = changed_fields(fields, previous.as_ref(), config);
        store::append_version(
            transaction,
            self.kind,
            &self.scope,
            id,
            active,
            &NewVersion {
                config,
                changed: &changed,
                message,
            },
        )
        .await
    }

    async fn get_version(&self, id: &str, version: &str) -> Result<Reply, Problem> {
        let mut connection = self.pool.acquire().await?;
        store::get_version(&mut connection, self.kind, &self.scope, id, version)
            .await
            .map(|version| Reply::Json(version.record))
    }

    async fn compare(&self, id: &str, from: &str, to: &str) -> Result<Reply, Problem> {
        let mut connection = self.pool.acquire().await?;
        let from = store::get_version(&mut connection, self.kind, &self.scope, id, from).await?;
        let to = store::get_version(&mut connection, self.kind, &self.scope, id, to).await?;
        let diffs = self
            .kind
            .snapshot_fields()
            .iter()
            .filter(|field| !validate::same(from.record.get(**field), to.record.get(**field)))
            .map(|field| {
                let mut diff = Map::new();
                diff.insert("field".to_owned(), json!(field));
                for (key, version) in [("previousValue", &from), ("currentValue", &to)] {
                    if let Some(value) = version.record.get(*field) {
                        diff.insert(key.to_owned(), value.clone());
                    }
                }
                Value::Object(diff)
            })
            .collect::<Vec<_>>();
        Ok(Reply::Json(json!({
            "diffs": diffs,
            "fromVersion": from.record,
            "toVersion": to.record
        })))
    }

    async fn activate(&self, id: &str, version: &str) -> Result<Reply, Problem> {
        let mut transaction = self.pool.begin().await?;
        self.lock(&mut transaction, id).await?;
        let version =
            store::get_version(&mut transaction, self.kind, &self.scope, id, version).await?;
        store::activate(&mut transaction, self.kind, &self.scope, id, &version.id).await?;
        transaction.commit().await?;
        Ok(Reply::Json(json!({
            "success": true,
            "message": format!("Version {} is now active", version.number),
            "activeVersionId": version.id
        })))
    }

    async fn restore(&self, id: &str, version: &str) -> Result<Reply, Problem> {
        let mut transaction = self.pool.begin().await?;
        let parent = self.lock(&mut transaction, id).await?;
        let source =
            store::get_version(&mut transaction, self.kind, &self.scope, id, version).await?;
        let latest = store::latest_version(&mut transaction, self.kind, &self.scope, id).await?;
        store::touch_parent(&mut transaction, self.kind, &self.scope, id, None, None).await?;
        let created = self
            .append_snapshot(
                &mut transaction,
                id,
                parent.active.as_deref(),
                latest.as_ref(),
                &source.config(self.kind.snapshot_fields()),
                Some(&format!("Restored from version {}", source.number)),
            )
            .await?;
        transaction.commit().await?;
        Ok(Reply::Json(created.record))
    }

    async fn delete_version(&self, id: &str, version: &str) -> Result<Reply, Problem> {
        let mut transaction = self.pool.begin().await?;
        let parent = self.lock(&mut transaction, id).await?;
        let version =
            store::get_version(&mut transaction, self.kind, &self.scope, id, version).await?;
        if parent.active.as_deref() == Some(version.id.as_str()) {
            return Err(Problem::ActiveVersion);
        }
        store::delete_version(&mut transaction, self.kind, id, &version.id).await?;
        transaction.commit().await?;
        Ok(Reply::Json(json!({
            "success": true,
            "message": format!("Version {} deleted successfully", version.number)
        })))
    }
}

fn take_record(config: &mut Map<String, Value>, key: &str) -> Option<Map<String, Value>> {
    match config.remove(key) {
        Some(Value::Object(record)) => Some(record),
        _ => None,
    }
}
