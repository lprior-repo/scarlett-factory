pub mod api;
pub mod common;
pub mod detail;
pub mod editor;
pub mod list;
pub mod models;

#[cfg(test)]
mod page_tests;

pub const LIST_PATH_FORMAT: &str = "/factories/{project_id}/scorers";
pub const DETAIL_PATH_FORMAT: &str = "/factories/{project_id}/scorers/{scorer_id}";
pub const CREATE_PATH_FORMAT: &str = "/factories/{project_id}/scorers/new";
pub const EDIT_PATH_FORMAT: &str = "/factories/{project_id}/scorers/{scorer_id}/edit";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScorersRoutes {
    pub project_id: String,
}

impl ScorersRoutes {
    pub fn new(project_id: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
        }
    }

    pub fn list(&self) -> String {
        format!("/factories/{}/scorers", self::api::encode(&self.project_id))
    }

    pub fn detail(&self, scorer_id: &str) -> String {
        format!(
            "/factories/{}/scorers/{}",
            self::api::encode(&self.project_id),
            self::api::encode(scorer_id)
        )
    }

    pub fn create(&self) -> String {
        format!(
            "/factories/{}/scorers/new",
            self::api::encode(&self.project_id)
        )
    }

    pub fn edit(&self, scorer_id: &str) -> String {
        format!(
            "/factories/{}/scorers/{}/edit",
            self::api::encode(&self.project_id),
            self::api::encode(scorer_id)
        )
    }
}

pub struct S15;

pub fn registration() -> S15 {
    S15
}

pub const SCORERS_DOCUMENTATION_URL: &str = "https://docs.example.com/docs/evals/overview";
pub const SCORES_DOCUMENTATION_URL: &str = "https://docs.example.com/en/docs/evals/overview";

pub const SHORTCUT_CREATE_KEY: &str = "c";

pub const PER_PAGE: usize = 25;

pub const POLL_INTERVAL_MS: i32 = 15_000;

pub const MAX_NAME_LENGTH: usize = 100;
pub const MAX_DESCRIPTION_LENGTH: usize = 500;

pub const VALIDATION_NAME_REQUIRED: &str = "Name is required";
pub const VALIDATION_NAME_TOO_LONG: &str = "Name must be 100 characters or less";
pub const VALIDATION_DESCRIPTION_TOO_LONG: &str = "Description must be 500 characters or less";
pub const VALIDATION_PROVIDER_REQUIRED: &str = "Provider is required";
pub const VALIDATION_MODEL_REQUIRED: &str = "Model is required";
pub const VALIDATION_INSTRUCTIONS_REQUIRED: &str = "Instructions are required";
pub const VALIDATION_FORM_SUMMARY: &str = "Please fill in all required fields";
pub const VALIDATION_SCORE_RANGE_INVALID: &str =
    "Enter a finite minimum less than or equal to maximum";
pub const VALIDATION_SAMPLING_RATE_INVALID: &str = "Sampling rate must be between 0 and 1";

pub const TOAST_SCORER_CREATED: &str = "Scorer created successfully";
pub const TOAST_DRAFT_SAVED: &str = "Draft saved";
pub const TOAST_VERSION_PUBLISHED: &str = "Version published";
pub const TOAST_EXPERIMENT_STARTED: &str = "Experiment started";

pub const TITLE_SCORERS: &str = "Scorers";
pub const TITLE_CREATE: &str = "Create scorer";
pub const TITLE_NOT_FOUND: &str = "Scorer not found";
pub const TITLE_SESSION_EXPIRED: &str = "Session Expired";
pub const TITLE_PERMISSION_DENIED: &str = "Permission Denied";
pub const TITLE_LOAD_FAILED: &str = "Failed to load scorer";
pub const TITLE_LOAD_SCORERS_FAILED: &str = "Failed to load scorers";
pub const TITLE_UNPUBLISHED_CHANGES: &str = "Unpublished changes";
pub const TITLE_PREVIOUS_VERSION: &str = "This is a previous version";

pub const EMPTY_NO_SCORERS: &str = "No Scorers yet";
pub const EMPTY_NO_SCORERS_HINT: &str =
    "Configure scorers in code to get started. More info in the documentation.";
pub const EMPTY_NO_SCORES: &str = "No scores yet";
pub const EMPTY_NO_SCORES_HINT: &str = "Scores will appear here once a scorer evaluates agents or workflows. More info in the documentation.";
pub const EMPTY_NO_MATCH: &str = "No scorers match your filters.";

pub const STATUS_DRAFT: &str = "draft";
pub const STATUS_PUBLISHED: &str = "published";

pub const SOURCE_CODE: &str = "code";
pub const SOURCE_STORED: &str = "stored";
pub const SOURCE_FS: &str = "fs";
