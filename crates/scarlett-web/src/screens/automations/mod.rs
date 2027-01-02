pub mod api;
mod automation_detail;
mod automation_editor;
mod automation_form;
#[cfg(test)]
mod automation_form_tests;
mod automations;
mod common;
mod common_ui;
mod schedules;

pub use automation_detail::AutomationDetailScreen;
pub use automation_editor::{AutomationEditScreen, AutomationNewScreen};
pub use automation_form::{
    AutomationForm, AutomationFormValues, CronPreset, describe_cron, is_form_valid, kebabify,
    values_from_run,
};
pub use automations::AutomationsScreen;
pub use common_ui::{ROUTES, RouteMetadata, S8Registration, registration};
pub use schedules::{ScheduleDetailScreen, SchedulesListScreen};
