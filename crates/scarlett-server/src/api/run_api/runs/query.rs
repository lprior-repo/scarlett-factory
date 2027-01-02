use std::str::FromStr;

use jiff::Timestamp;

use super::codec::RunId;
use super::error::ApiError;
use super::port::{BoardColumn, Direction, Identity, ListQuery, Sort};

const DEFAULT_PAGE_LIMIT: u32 = 20;
const MAX_PAGE_LIMIT: u32 = 100;
const MAX_PAGE_OFFSET: u32 = 1_000_000;

fn parse_column(text: &str) -> Option<BoardColumn> {
    Some(match text {
        "pending" => BoardColumn::Pending,
        "runnable" => BoardColumn::Runnable,
        "initializing" => BoardColumn::Initializing,
        "running" => BoardColumn::Running,
        "blocked" => BoardColumn::Blocked,
        "succeeded" => BoardColumn::Succeeded,
        "failed" => BoardColumn::Failed,
        "archived" => BoardColumn::Archived,
        "removing" => BoardColumn::Removing,
        _ => return None,
    })
}

fn parse_sort(text: &str) -> Option<Sort> {
    Some(match text {
        "created_at" => Sort::CreatedAt,
        "updated_at" => Sort::UpdatedAt,
        "status" => Sort::Status,
        "elapsed" => Sort::Elapsed,
        "repo" => Sort::Repo,
        "title" => Sort::Title,
        "workflow" => Sort::Workflow,
        "changes" => Sort::Changes,
        "size" => Sort::Size,
        _ => return None,
    })
}

fn invalid(name: &str) -> ApiError {
    ApiError::bad_request(format!("invalid {name}"))
}

pub fn parse_list_query(raw: Option<&str>) -> Result<ListQuery, ApiError> {
    let mut query = ListQuery {
        limit: DEFAULT_PAGE_LIMIT,
        ..ListQuery::default()
    };
    for (key, value) in form_urlencoded::parse(raw.unwrap_or_default().as_bytes()) {
        match key.as_ref() {
            "page[limit]" => {
                let parsed = value.parse::<u32>().map_err(|_| invalid("page[limit]"))?;
                query.limit = parsed.clamp(1, MAX_PAGE_LIMIT);
            }
            "page[offset]" => {
                let parsed = value.parse::<u32>().map_err(|_| invalid("page[offset]"))?;
                query.offset = parsed.min(MAX_PAGE_OFFSET);
            }
            "include_archived" => {
                query.include_archived = value.parse().map_err(|_| invalid("include_archived"))?;
            }
            "parent_id" => {
                query.parent_id = Some(RunId::from_str(&value).map_err(|_| invalid("parent_id"))?);
            }
            "status" => {
                query
                    .columns
                    .push(parse_column(&value).ok_or_else(|| invalid("status"))?);
            }
            "sort" => query.sort = parse_sort(&value).ok_or_else(|| invalid("sort"))?,
            "direction" => {
                query.direction = match value.as_ref() {
                    "asc" => Direction::Asc,
                    "desc" => Direction::Desc,
                    _ => return Err(invalid("direction")),
                };
            }
            _ => {}
        }
    }
    Ok(query)
}

fn created_label(at: Timestamp) -> String {
    let format = if at.subsec_nanosecond() == 0 {
        "%Y-%m-%dT%H:%M:%S+00:00"
    } else {
        "%Y-%m-%dT%H:%M:%S%.3f+00:00"
    };
    at.strftime(format).to_string()
}

fn label(run: &Identity) -> String {
    let workflow = run
        .workflow_name
        .as_deref()
        .or(run.workflow_slug.as_deref())
        .unwrap_or("-");
    let origin = run.repository_origin_url.as_deref().unwrap_or("-");
    let created = run
        .id
        .created_at()
        .map_or_else(|| "-".to_string(), created_label);
    format!(
        "{} created_at={created} workflow={workflow} origin={origin}",
        run.id
    )
}

pub fn ambiguous_prefix(selector: &str, total: u64, first: &[Identity]) -> ApiError {
    let matches = first.iter().map(label).collect::<Vec<_>>().join(", ");
    let listed = u64::try_from(first.len()).unwrap_or(u64::MAX);
    let rest = match total.saturating_sub(listed) {
        0 => String::new(),
        more => format!(", and {more} more"),
    };
    ApiError::bad_request(format!(
        "Ambiguous prefix '{selector}': {total} runs match: {matches}{rest}"
    ))
}
