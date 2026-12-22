use std::future::Future;
use std::pin::Pin;
use std::process::Stdio;

use serde_json::{Map, Value};
use sqlx::{Column, Connection, Row, TypeInfo};

use crate::error::ReplayError;
use crate::plan::ReplayPlan;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
pub type AssertRow = Box<dyn Fn(&Value) -> Result<(), ReplayError> + Send + Sync>;

pub trait ServerControl: Send {
    fn start<'a>(&'a mut self, plan: &'a ReplayPlan) -> BoxFuture<'a, Result<u32, ReplayError>>;
    fn stop<'a>(&'a mut self) -> BoxFuture<'a, Result<u32, ReplayError>>;
}

pub trait RowStore: Send + Sync {
    fn fetch_rows<'a>(
        &'a self,
        plan: &'a ReplayPlan,
    ) -> BoxFuture<'a, Result<Vec<Value>, ReplayError>>;
}

pub struct StdServerControl {
    child: Option<tokio::process::Child>,
}

impl StdServerControl {
    pub fn new() -> Self {
        Self { child: None }
    }
}

impl Default for StdServerControl {
    fn default() -> Self {
        Self::new()
    }
}

impl ServerControl for StdServerControl {
    fn start<'a>(&'a mut self, plan: &'a ReplayPlan) -> BoxFuture<'a, Result<u32, ReplayError>> {
        Box::pin(async move {
            let Some((program, args)) = plan.server_command.split_first() else {
                return Err(ReplayError::Spawn {
                    message: String::from("server command is empty"),
                });
            };
            let mut command = tokio::process::Command::new(program);
            command
                .args(args)
                .current_dir(&plan.workdir)
                .process_group(0)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            let child = command.spawn().map_err(|error| ReplayError::Spawn {
                message: error.to_string(),
            })?;
            let pid = child.id().ok_or_else(|| ReplayError::Spawn {
                message: String::from("server child has no pid"),
            })?;
            self.child = Some(child);
            Ok(pid)
        })
    }

    fn stop<'a>(&'a mut self) -> BoxFuture<'a, Result<u32, ReplayError>> {
        Box::pin(async move {
            let mut child = self.child.take().ok_or_else(|| ReplayError::Stop {
                message: String::from("no server child to stop"),
            })?;
            let pid = child.id().ok_or_else(|| ReplayError::Stop {
                message: String::from("server child has no pid"),
            })?;
            let group = format!("-{pid}");
            let group_killed = tokio::process::Command::new("kill")
                .arg("-KILL")
                .arg("--")
                .arg(&group)
                .status()
                .await
                .is_ok_and(|status| status.success());
            if !group_killed {
                child.start_kill().map_err(|error| ReplayError::Stop {
                    message: error.to_string(),
                })?;
            }
            child.wait().await.map_err(|error| ReplayError::Stop {
                message: error.to_string(),
            })?;
            Ok(pid)
        })
    }
}

pub struct PgRowStore;

impl RowStore for PgRowStore {
    fn fetch_rows<'a>(
        &'a self,
        plan: &'a ReplayPlan,
    ) -> BoxFuture<'a, Result<Vec<Value>, ReplayError>> {
        Box::pin(async move {
            let mut connection =
                sqlx::PgConnection::connect(&plan.db_url)
                    .await
                    .map_err(|error| ReplayError::RowQuery {
                        message: error.to_string(),
                    })?;
            let rows = sqlx::query(&plan.result_sql)
                .fetch_all(&mut connection)
                .await
                .map_err(|error| ReplayError::RowQuery {
                    message: error.to_string(),
                })?;
            rows.iter().map(pg_row_to_json).collect()
        })
    }
}

fn pg_row_to_json(row: &sqlx::postgres::PgRow) -> Result<Value, ReplayError> {
    let mut map = Map::new();
    for (index, column) in row.columns().iter().enumerate() {
        map.insert(
            column.name().to_owned(),
            column_value(row, index, column.type_info().name())?,
        );
    }
    Ok(Value::Object(map))
}

fn column_value(
    row: &sqlx::postgres::PgRow,
    index: usize,
    type_name: &str,
) -> Result<Value, ReplayError> {
    macro_rules! typed {
        ($type:ty) => {
            match row.try_get::<Option<$type>, _>(index) {
                Ok(Some(value)) => Value::from(value),
                Ok(None) => Value::Null,
                Err(error) => {
                    return Err(ReplayError::RowQuery {
                        message: format!("{type_name} column {index}: {error}"),
                    })
                }
            }
        };
    }
    let value = match type_name {
        "TEXT" | "VARCHAR" | "BPCHAR" | "NAME" => typed!(String),
        "INT8" => typed!(i64),
        "INT4" => typed!(i32),
        "INT2" => typed!(i16),
        "FLOAT8" => typed!(f64),
        "FLOAT4" => typed!(f32),
        "BOOL" => typed!(bool),
        "JSON" | "JSONB" => typed!(Value),
        other => {
            return Err(ReplayError::RowQuery {
                message: format!("unsupported column type {other} at index {index}"),
            });
        }
    };
    Ok(value)
}
