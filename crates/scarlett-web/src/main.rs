#![allow(non_snake_case)]

mod api;
mod attention;
mod audit;
mod board;
mod board_change_request;
mod board_outcome;
mod board_run_queue;
mod board_settings;
mod card_metadata;
mod card_page;
mod card_review;
mod rust_gates;
mod card_run_approval;
mod card_timeline;
mod clarity;
mod command_palette;
mod create_board;
mod daily;
mod lane_capacity;
mod budget_center;
mod dates;
mod external_links;
mod factory_switcher;
mod features;
mod feed;
mod fleet;
mod flow_count;
mod flow_snapshot;
mod goals;
mod intake;
mod intake_history;
mod intake_test;
mod intake_test_result;
mod knowledge;
mod models;
mod nav;
mod new_session;
mod operations;
mod overview;
mod pages;
mod playground;
mod screens;
mod routes;
mod rule_decisions;
mod run_source;
mod schedules;
mod sessions;
mod settings;
pub(crate) use routes::Route;
pub(crate) use shell::ErrorNotice;
mod shell;
mod stored_agents;
mod agent_approvals;
mod ui;
mod view;
mod workflow_runs;

fn main() {
    #[cfg(target_arch = "wasm32")]
    std::panic::set_hook(Box::new(|panic| {
        web_sys::console::error_1(&panic.to_string().into());
    }));
    settings::apply_stored_theme();
    dioxus::launch(shell::App);
}
