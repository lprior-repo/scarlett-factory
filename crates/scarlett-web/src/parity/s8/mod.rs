pub mod api;
mod common;
mod common_ui;
mod automation_form;
mod automation_editor;
mod automation_detail;
mod automations;
mod schedules;

pub use automation_form::{AutomationForm, AutomationFormValues, CronPreset, describe_cron, is_form_valid, kebabify, values_from_run};
pub use common_ui::{ROUTES, RouteMetadata, S8Registration, registration};
pub use automation_editor::{AutomationEditScreen, AutomationNewScreen};
pub use automations::AutomationsScreen;
pub use automation_detail::AutomationDetailScreen;
pub use schedules::{ScheduleDetailScreen, SchedulesListScreen};
