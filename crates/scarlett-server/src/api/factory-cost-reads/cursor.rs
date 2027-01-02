use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    v: u8,
    kind: String,
    project: String,
    from: String,
    to: String,
    filter: Option<String>,
    run_kind: Option<String>,
    after: Value,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ModelKey {
    pub(super) provider: Option<String>,
    pub(super) model: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RunKey {
    pub(super) created_at: String,
    #[serde(default = "factory_run_kind")]
    pub(super) run_kind: String,
    pub(super) run_id: String,
}

fn factory_run_kind() -> String {
    "factory".to_owned()
}

struct Binding<'a> {
    kind: &'a str,
    project: &'a str,
    from: &'a str,
    to: &'a str,
    filter: Option<&'a str>,
    run_kind: Option<&'a str>,
}

fn encode(cursor: &Cursor) -> Result<String, ()> {
    let bytes = serde_json::to_vec(cursor).map_err(|_| ())?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn decode(value: &str, binding: Binding<'_>) -> Result<Cursor, ()> {
    if value.is_empty() || value.len() > 2048 {
        return Err(());
    }
    let bytes = URL_SAFE_NO_PAD.decode(value).map_err(|_| ())?;
    if bytes.len() > 4096 || URL_SAFE_NO_PAD.encode(&bytes) != value {
        return Err(());
    }
    let cursor: Cursor = serde_json::from_slice(&bytes).map_err(|_| ())?;
    if serde_json::to_vec(&cursor).map_err(|_| ())? != bytes {
        return Err(());
    }
    if cursor.v != 1
        || cursor.kind != binding.kind
        || cursor.project != binding.project
        || cursor.from != binding.from
        || cursor.to != binding.to
        || cursor.filter.as_deref() != binding.filter
        || cursor.run_kind.as_deref() != binding.run_kind
    {
        return Err(());
    }
    Ok(cursor)
}

pub(super) fn model(
    project: &str,
    from: &str,
    to: &str,
    provider: Option<&str>,
    key: &ModelKey,
) -> Result<String, ()> {
    encode(&Cursor {
        v: 1,
        kind: "models".to_owned(),
        project: project.to_owned(),
        from: from.to_owned(),
        to: to.to_owned(),
        filter: provider.map(str::to_owned),
        run_kind: None,
        after: serde_json::to_value(key).map_err(|_| ())?,
    })
}

pub(super) fn run(
    project: &str,
    from: &str,
    to: &str,
    status: Option<&str>,
    run_kind: Option<&str>,
    key: &RunKey,
) -> Result<String, ()> {
    encode(&Cursor {
        v: 1,
        kind: "runs".to_owned(),
        project: project.to_owned(),
        from: from.to_owned(),
        to: to.to_owned(),
        filter: status.map(str::to_owned),
        run_kind: run_kind.map(str::to_owned),
        after: serde_json::to_value(key).map_err(|_| ())?,
    })
}

pub(super) fn model_before(
    value: Option<&str>,
    project: &str,
    from: &str,
    to: &str,
    provider: Option<&str>,
) -> Result<Option<ModelKey>, ()> {
    value
        .map(|value| {
            let cursor = decode(
                value,
                Binding {
                    kind: "models",
                    project,
                    from,
                    to,
                    filter: provider,
                    run_kind: None,
                },
            )?;
            serde_json::from_value(cursor.after).map_err(|_| ())
        })
        .transpose()
}

pub(super) fn run_before(
    value: Option<&str>,
    project: &str,
    from: &str,
    to: &str,
    status: Option<&str>,
    run_kind: Option<&str>,
) -> Result<Option<RunKey>, ()> {
    value
        .map(|value| {
            let cursor = decode(
                value,
                Binding {
                    kind: "runs",
                    project,
                    from,
                    to,
                    filter: status,
                    run_kind,
                },
            )?;
            serde_json::from_value(cursor.after).map_err(|_| ())
        })
        .transpose()
}
