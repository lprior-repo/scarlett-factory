use crate::cost_controls::{
    CostBudgets, RoutingRecommendations, decode_cost_budgets, decode_recommendations,
    validate_recommendation_cursor,
};
use crate::fence::Selection;
use crate::model::{
    ApiError, DailyCost, FlowRun, Goal, Project, RunFilter, decode_daily, decode_goals,
    decode_project_list, decode_run_detail, decode_runs,
};
use crate::transport::LoopbackUrl;
use makepad_widgets::makepad_platform::thread::SignalToUI;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::thread;

#[derive(Clone, Debug)]
pub enum Command {
    Projects { request: u64 },
    Project {
        selection: Selection,
        request: u64,
        project: String,
        date: String,
    },
    RunDetail {
        selection: Selection,
        request: u64,
        project: String,
        run: String,
    },
    RunPage {
        selection: Selection,
        request: u64,
        project: String,
        filter: RunFilter,
        before: Option<String>,
    },
    CostBudgets {
        selection: Selection,
        request: u64,
        project: String,
    },
    RoutingRecommendations {
        selection: Selection,
        request: u64,
        project: String,
        status: String,
        before: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub enum Message {
    Projects {
        request: u64,
        result: Result<Vec<Project>, ApiError>,
    },
    Project {
        selection: Selection,
        request: u64,
        result: ProjectData,
    },
    RunDetail {
        selection: Selection,
        request: u64,
        result: Result<String, ApiError>,
    },
    RunPage {
        selection: Selection,
        request: u64,
        filter: RunFilter,
        before: Option<String>,
        result: Result<(Vec<FlowRun>, Option<String>), ApiError>,
    },
    CostBudgets {
        selection: Selection,
        request: u64,
        result: Result<CostBudgets, ApiError>,
    },
    RoutingRecommendations {
        selection: Selection,
        request: u64,
        status: String,
        before: Option<String>,
        result: Result<RoutingRecommendations, ApiError>,
    },
}

#[derive(Clone, Debug)]
pub struct ProjectData {
    pub goals: Result<Vec<Goal>, ApiError>,
    pub daily: Result<DailyCost, ApiError>,
}

pub struct Worker {
    pub commands: SyncSender<Command>,
    pub messages: Receiver<Message>,
}

impl Worker {
    pub fn start(url: LoopbackUrl) -> Result<Self, String> {
        let (command_tx, command_rx) = std::sync::mpsc::sync_channel(8);
        let (message_tx, message_rx) = std::sync::mpsc::sync_channel(32);
        thread::Builder::new()
            .name("scarlett-native-reads".into())
            .spawn(move || run(url, command_rx, message_tx))
            .map_err(|error| error.to_string())?;
        Ok(Self {
            commands: command_tx,
            messages: message_rx,
        })
    }

    pub fn send(&self, command: Command) -> Result<(), String> {
        self.commands.try_send(command).map_err(|error| match error {
            TrySendError::Full(_) => "Read queue is full; try again".into(),
            TrySendError::Disconnected(_) => "Read worker stopped".into(),
        })
    }

    pub fn poll(&self) -> Vec<Message> {
        let mut messages = Vec::new();
        while let Ok(message) = self.messages.try_recv() {
            messages.push(message);
        }
        messages
    }
}

fn run(
    url: LoopbackUrl,
    commands: Receiver<Command>,
    messages: SyncSender<Message>,
) {
    while let Ok(command) = commands.recv() {
        let message = match command {
            Command::Projects { request } => Message::Projects {
                request,
                result: get(&url, "/web/factory/projects", false, decode_project_list),
            },
            Command::Project {
                selection,
                request,
                project,
                date,
            } => {
                let result = read_project(&url, &project, &date);
                Message::Project {
                    selection,
                    request,
                    result,
                }
            }
            Command::RunPage {
                selection,
                request,
                project,
                filter,
                before,
            } => {
                let result = read_run_page(&url, &project, &filter, before.as_deref());
                Message::RunPage {
                    selection,
                    request,
                    filter,
                    before,
                    result,
                }
            }
            Command::CostBudgets {
                selection,
                request,
                project,
            } => {
                let result = cost_budgets_path(&project)
                    .and_then(|path| get(&url, &path, false, decode_cost_budgets));
                Message::CostBudgets { selection, request, result }
            }
            Command::RoutingRecommendations {
                selection,
                request,
                project,
                status,
                before,
            } => {
                let result = recommendations_path(&project, &status, before.as_deref())
                    .and_then(|path| get(&url, &path, false, decode_recommendations));
                Message::RoutingRecommendations { selection, request, status, before, result }
            }
            Command::RunDetail {
                selection,
                request,
                project,
                run,
            } => {
                let result = encode_segment(&project)
                    .and_then(|project| encode_segment(&run).map(|run| (project, run)))
                    .and_then(|(project, run)| {
                        let path = format!("/api/flow/{project}/runs/{run}");
                        get(&url, &path, true, decode_run_detail).map(|detail| detail.report)
                    });
                Message::RunDetail {
                    selection,
                    request,
                    result,
                }
            }
        };
        if messages.send(message).is_err() {
            break;
        }
        SignalToUI::set_ui_signal();
    }
}

fn read_project(url: &LoopbackUrl, project: &str, date: &str) -> ProjectData {
    let valid = encode_segment(project).and_then(|project| {
        if date.is_empty() { Ok(()) } else { encode_date(date) }.map(|_| project)
    });
    match valid {
        Ok(project) => {
            let goals_path = format!("/web/factory/projects/{project}/goals");
            let daily_path = if date.is_empty() {
                format!("/web/factory/projects/{project}/daily")
            } else {
                format!("/web/factory/projects/{project}/daily?date={date}")
            };
            ProjectData {
                goals: get(url, &goals_path, false, decode_goals),
                daily: get(url, &daily_path, false, decode_daily),
            }
        }
        Err(error) => ProjectData {
            goals: Err(error.clone()),
            daily: Err(error),
        },
    }
}

pub fn current_utc_date() -> String {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_else(|error| -(error.duration().as_secs() as i64));
    utc_date(seconds)
}

fn utc_date(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let mut year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02}")
}

fn run_page_path(project: &str, filter: &RunFilter, before: Option<&str>) -> Result<String, ApiError> {
    let project = encode_segment(project)?;
    encode_date(&filter.date)?;
    let mut path = format!(
        "/web/factory/projects/{project}/costs/runs?from={}T00:00:00Z&to={}T23:59:59.999999999Z&limit=25",
        filter.date, filter.date
    );
    if let Some(before) = before {
        path.push_str("&before=");
        path.push_str(&encode_segment(before)?);
    }
    if let Some(status) = &filter.status {
        encode_status(status)?;
        path.push_str("&status=");
        path.push_str(status);
    }
    Ok(path)
}

fn read_run_page(
    url: &LoopbackUrl,
    project: &str,
    filter: &RunFilter,
    before: Option<&str>,
) -> Result<(Vec<FlowRun>, Option<String>), ApiError> {
    let path = run_page_path(project, filter, before)?;
    get(url, &path, true, decode_runs)
}

fn get<T>(
    url: &LoopbackUrl,
    path: &str,
    native_flow: bool,
    decode: impl FnOnce(&[u8]) -> Result<T, String>,
) -> Result<T, ApiError> {
    let response = url.get(path, native_flow).map_err(|message| ApiError {
        code: "transport".into(),
        message,
    })?;
    decode_response(response, decode)
}

fn decode_response<T>(
    response: crate::transport::HttpResponse,
    decode: impl FnOnce(&[u8]) -> Result<T, String>,
) -> Result<T, ApiError> {
    if !(200..300).contains(&response.status) {
        return Err(ApiError::decode(&response.body, response.status));
    }
    decode(&response.body).map_err(|message| ApiError {
        code: "invalid_response".into(),
        message,
    })
}

fn encode_segment(value: &str) -> Result<String, ApiError> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        return Err(ApiError {
            code: "invalid_identifier".into(),
            message: "Project and run identifiers contain unsupported characters".into(),
        });
    }
    Ok(value.to_owned())
}

fn cost_budgets_path(project: &str) -> Result<String, ApiError> {
    let project = encode_segment(project)?;
    Ok(format!("/web/factory/projects/{project}/cost-budgets"))
}

fn recommendations_path(project: &str, status: &str, before: Option<&str>) -> Result<String, ApiError> {
    let project = encode_segment(project)?;
    encode_recommendation_status(status)?;
    let mut path = format!("/web/factory/projects/{project}/routing-recommendations?status={status}&limit=25");
    if let Some(before) = before {
        validate_recommendation_cursor(before).map_err(|message| ApiError {
            code: "invalid_cursor".into(),
            message,
        })?;
        path.push_str("&before=");
        path.push_str(before);
    }
    Ok(path)
}

fn encode_recommendation_status(value: &str) -> Result<(), ApiError> {
    if matches!(value, "pending" | "applied" | "dismissed") {
        Ok(())
    } else {
        Err(ApiError {
            code: "invalid_status".into(),
            message: "Unsupported recommendation status".into(),
        })
    }
}

fn encode_status(value: &str) -> Result<(), ApiError> {
    if matches!(value, "running" | "success" | "failed" | "halted" | "cancelled") {
        Ok(())
    } else {
        Err(ApiError {
            code: "invalid_status".into(),
            message: "Unsupported run status".into(),
        })
    }
}

fn encode_date(value: &str) -> Result<(), ApiError> {
    let valid = value.len() == 10
        && value
            .bytes()
            .enumerate()
            .all(|(index, byte)| match index {
                4 | 7 => byte == b'-',
                _ => byte.is_ascii_digit(),
            });
    if valid {
        Ok(())
    } else {
        Err(ApiError {
            code: "invalid_date".into(),
            message: "Date must use YYYY-MM-DD".into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_cannot_change_the_request_path() {
        assert!(encode_segment("project/other").is_err());
        assert!(encode_segment("project?admin=true").is_err());
        assert!(encode_segment("project_1-a").is_ok());
    }

    #[test]
    fn date_shape_is_checked_before_sending() {
        assert!(encode_date("2027-01-01").is_ok());
        assert!(encode_date("2027-01-01&x=1").is_err());
    }

    #[test]
    fn cost_control_paths_match_settled_routes() {
        assert_eq!(cost_budgets_path("p1").unwrap(), "/web/factory/projects/p1/cost-budgets");
        assert_eq!(
            recommendations_path("p1", "pending", None).unwrap(),
            "/web/factory/projects/p1/routing-recommendations?status=pending&limit=25"
        );
        let cursor = "00000000-0000-0000-0000-000000000001";
        assert_eq!(
            recommendations_path("p1", "pending", Some(cursor)).unwrap(),
            "/web/factory/projects/p1/routing-recommendations?status=pending&limit=25&before=00000000-0000-0000-0000-000000000001"
        );
        assert!(recommendations_path("p1", "unknown", None).is_err());
        assert!(recommendations_path("p1", "pending", Some("ABC")).is_err());
        assert!(recommendations_path("p1", "pending", Some("00000000-0000-0000-0000-00000000000G")).is_err());
    }

    #[test]
    fn utc_dates_cover_epoch_and_leap_days() {
        assert_eq!(utc_date(0), "1970-01-01");
        assert_eq!(utc_date(1_582_934_400), "2020-02-29");
        assert_eq!(utc_date(-1), "1969-12-31");
    }

    #[test]
    fn run_page_uses_cost_window_cursor_and_status_fields() {
        let filter = RunFilter { status: Some("failed".into()), date: "2027-01-01".into() };
        assert_eq!(
            run_page_path("p1", &filter, Some("cursor")).unwrap(),
            "/web/factory/projects/p1/costs/runs?from=2027-01-01T00:00:00Z&to=2027-01-01T23:59:59.999999999Z&limit=25&before=cursor&status=failed"
        );
        assert!(run_page_path("p1", &RunFilter::default(), None).is_err());
        assert!(run_page_path("p1", &RunFilter { status: Some("unknown".into()), date: "2027-01-01".into() }, None).is_err());
    }
}
