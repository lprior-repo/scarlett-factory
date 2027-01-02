use crate::fence::Selection;
use crate::model::{
    ApiError, DailyCost, FlowRun, Goal, Project, decode_daily, decode_goals,
    decode_project_list, decode_run_detail, decode_runs,
};
use crate::transport::LoopbackUrl;
use makepad_widgets::makepad_platform::thread::SignalToUI;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};
use std::thread;

#[derive(Clone, Debug)]
pub enum Command {
    Projects,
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
}

#[derive(Clone, Debug)]
pub enum Message {
    Projects(Result<Vec<Project>, ApiError>),
    Project {
        selection: Selection,
        request: u64,
        result: Result<ProjectData, ApiError>,
    },
    RunDetail {
        selection: Selection,
        request: u64,
        result: Result<String, ApiError>,
    },
}

#[derive(Clone, Debug)]
pub struct ProjectData {
    pub goals: Vec<Goal>,
    pub daily: DailyCost,
    pub runs: Vec<FlowRun>,
    pub next_cursor: Option<String>,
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
            Command::Projects => Message::Projects(
                url.get("/web/factory/projects", false)
                    .and_then(|response| decode_response(response, decode_project_list)),
            ),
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
            Command::RunDetail {
                selection,
                request,
                project,
                run,
            } => {
                let path = format!("/api/flow/{project}/runs/{run}");
                let result = url
                    .get(&path, true)
                    .and_then(|response| decode_response(response, decode_run_detail))
                    .map(|detail| detail.report);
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

fn read_project(url: &LoopbackUrl, project: &str, date: &str) -> Result<ProjectData, ApiError> {
    let encoded_project = encode_segment(project)?;
    encode_date(date)?;
    let goals_path = format!("/web/factory/projects/{encoded_project}/goals");
    let daily_path = format!("/web/factory/projects/{encoded_project}/daily?date={date}");
    let runs_path = format!("/api/flow/{encoded_project}/runs");
    let goals = url
        .get(&goals_path, false)
        .and_then(|response| decode_response(response, decode_goals))?;
    let daily = url
        .get(&daily_path, false)
        .and_then(|response| decode_response(response, decode_daily))?;
    let (runs, next_cursor) = url
        .get(&runs_path, true)
        .and_then(|response| decode_response(response, decode_runs))?;
    Ok(ProjectData {
        goals,
        daily,
        runs,
        next_cursor,
    })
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
}
