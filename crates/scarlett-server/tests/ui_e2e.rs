#![forbid(unsafe_code)]

#[allow(dead_code)]
mod e2e_support;
#[allow(dead_code)]
mod ui_support;

#[path = "ui_e2e/actions.rs"]
mod actions;
#[path = "ui_e2e/automation_flow.rs"]
mod automation_flow;
#[path = "ui_e2e/boards_cards.rs"]
mod boards_cards;
#[path = "ui_e2e/catalog_navigation.rs"]
mod catalog_navigation;
#[path = "ui_e2e/cms_agents.rs"]
mod cms_agents;
#[path = "ui_e2e/data_checks.rs"]
mod data_checks;
#[path = "ui_e2e/data_eval.rs"]
mod data_eval;
#[path = "ui_e2e/failures.rs"]
mod failures;
#[path = "ui_e2e/forms.rs"]
mod forms;
#[path = "ui_e2e/install.rs"]
mod install;
#[cfg(target_os = "linux")]
#[path = "ui_e2e/factory_journey.rs"]
mod factory_journey;
#[cfg(target_os = "linux")]
#[path = "ui_e2e/factory_journey_github.rs"]
mod factory_journey_github;
#[cfg(target_os = "linux")]
#[path = "ui_e2e/factory_journey_verifier.rs"]
mod factory_journey_verifier;
#[path = "ui_e2e/journeys.rs"]
mod journeys;
#[path = "ui_e2e/kit.rs"]
mod kit;
#[path = "ui_e2e/knowledge.rs"]
mod knowledge;
#[path = "ui_e2e/menu.rs"]
mod menu;
#[path = "ui_e2e/native_runs.rs"]
mod native_runs;
#[path = "ui_e2e/prompts.rs"]
mod prompts;
#[path = "ui_e2e/regressions.rs"]
mod regressions;
#[path = "ui_e2e/profile_chats.rs"]
mod profile_chats;
#[path = "ui_e2e/web_screens.rs"]
mod web_screens;
#[path = "ui_e2e/route_table.rs"]
mod route_table;
#[path = "ui_e2e/routes.rs"]
mod routes;
#[path = "ui_e2e/run_actions.rs"]
mod run_actions;
#[path = "ui_e2e/run_content.rs"]
mod run_content;
#[path = "ui_e2e/run_screens.rs"]
mod run_screens;
#[path = "ui_e2e/seed.rs"]
mod seed;
#[path = "ui_e2e/sessions.rs"]
mod sessions;
#[path = "ui_e2e/settings_skills.rs"]
mod settings_skills;
#[path = "ui_e2e/skills_actions.rs"]
mod skills_actions;
#[path = "ui_e2e/stored_agents.rs"]
mod stored_agents;
#[path = "ui_e2e/studio_settings.rs"]
mod studio_settings;
#[path = "ui_e2e/verification.rs"]
mod verification;

use kit::World;

async fn seeded() -> anyhow::Result<World> {
    let mut world = World::start().await?;
    let seeded = world.seed_data().await;
    let mut notes = seeded.notes;
    notes.extend(data_eval::seed(&mut world).await);
    notes.extend(automation_flow::seed(&mut world).await);
    notes.extend(settings_skills::seed(&mut world).await);
    notes.extend(settings_skills::seed_infrastructure(&mut world).await);
    notes.extend(boards_cards::seed(&mut world).await);
    for note in &notes {
        eprintln!("{note}");
    }
    Ok(world)
}

async fn finish(world: &World, result: anyhow::Result<()>) -> anyhow::Result<()> {
    world.ui.finish(result.is_err()).await?;
    result
}

#[test]
fn every_route_variant_has_a_browser_case() {
    let gaps = routes::coverage_gaps();
    assert!(
        gaps.is_empty(),
        "route coverage is out of date:\n{}",
        gaps.join("\n")
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs SCARLETT_DIOXUS_UI_DIST, SCARLETT_E2E_SHOTS, SCARLETT_TEST_DISPOSABLE_DB=yes, SCARLETT_PG_TEST_URL and chromedriver"]
async fn every_screen_opens_directly_and_after_reload() -> anyhow::Result<()> {
    let world = seeded().await?;
    let report = routes::run_all(&world).await;
    let total = report.passed.len() + report.failed.len() + report.skipped.len();
    let summary = format!(
        "covered {} of {} route cases ({} failed, {} not seeded)\n{}\n{}\n",
        report.passed.len(),
        total,
        report.failed.len(),
        report.skipped.len(),
        report.failed.join("\n"),
        report.skipped.join("\n")
    );
    std::fs::write(world.shots.join("coverage.txt"), &summary)?;
    eprintln!("{summary}");
    let verdict = if report.failed.is_empty() && report.skipped.is_empty() {
        Ok(())
    } else {
        Err(anyhow::anyhow!("{summary}"))
    };
    world
        .ui
        .finish(verdict.is_err() || !report.failed.is_empty())
        .await
        .ok();
    verdict
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs SCARLETT_DIOXUS_UI_DIST, SCARLETT_E2E_SHOTS, SCARLETT_TEST_DISPOSABLE_DB=yes, SCARLETT_PG_TEST_URL and chromedriver"]
async fn stored_agents_create_retry_and_delete() -> anyhow::Result<()> {
    let world = seeded().await?;
    let result = actions::stored_agents(&world).await;
    finish(&world, result).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs SCARLETT_DIOXUS_UI_DIST, SCARLETT_E2E_SHOTS, SCARLETT_TEST_DISPOSABLE_DB=yes, SCARLETT_PG_TEST_URL and chromedriver"]
async fn prompt_blocks_create_edit_and_delete() -> anyhow::Result<()> {
    let world = seeded().await?;
    let result = actions::prompt_blocks(&world).await;
    finish(&world, result).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs SCARLETT_DIOXUS_UI_DIST, SCARLETT_E2E_SHOTS, SCARLETT_TEST_DISPOSABLE_DB=yes, SCARLETT_PG_TEST_URL and chromedriver"]
async fn variable_double_click_sends_one_request() -> anyhow::Result<()> {
    let world = seeded().await?;
    let result = actions::variables(&world).await;
    finish(&world, result).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs SCARLETT_DIOXUS_UI_DIST, SCARLETT_E2E_SHOTS, SCARLETT_TEST_DISPOSABLE_DB=yes, SCARLETT_PG_TEST_URL and chromedriver"]
async fn journey_switching_projects_shows_no_old_data() -> anyhow::Result<()> {
    let world = seeded().await?;
    let result = journeys::switch_projects(&world).await;
    finish(&world, result).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs SCARLETT_DIOXUS_UI_DIST, SCARLETT_E2E_SHOTS, SCARLETT_TEST_DISPOSABLE_DB=yes, SCARLETT_PG_TEST_URL and chromedriver"]
async fn journey_chat_streams_the_answer() -> anyhow::Result<()> {
    let world = seeded().await?;
    let result = journeys::chat_streams_answer(&world).await;
    finish(&world, result).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs SCARLETT_DIOXUS_UI_DIST, SCARLETT_E2E_SHOTS, SCARLETT_TEST_DISPOSABLE_DB=yes, SCARLETT_PG_TEST_URL and chromedriver"]
async fn journey_tool_call_is_approved() -> anyhow::Result<()> {
    let world = seeded().await?;
    let result = journeys::approve_tool(&world).await;
    finish(&world, result).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs SCARLETT_DIOXUS_UI_DIST, SCARLETT_E2E_SHOTS, SCARLETT_TEST_DISPOSABLE_DB=yes, SCARLETT_PG_TEST_URL and chromedriver"]
async fn journey_workflow_runs_survives_reload_and_cancels() -> anyhow::Result<()> {
    let world = seeded().await?;
    let result = journeys::workflow_run(&world).await;
    finish(&world, result).await
}

macro_rules! browser_case {
    ($name:ident, $call:path) => {
        #[tokio::test(flavor = "multi_thread")]
        #[ignore = "needs SCARLETT_DIOXUS_UI_DIST, SCARLETT_E2E_SHOTS, SCARLETT_TEST_DISPOSABLE_DB=yes, SCARLETT_PG_TEST_URL and chromedriver"]
        async fn $name() -> anyhow::Result<()> {
            let world = seeded().await?;
            let result = $call(&world).await;
            finish(&world, result).await
        }
    };
}

browser_case!(journey_denied_tool_call_is_not_executed, journeys::reject_tool);

browser_case!(
    datasets_create_edit_items_and_delete_item,
    data_eval::datasets_crud
);
browser_case!(
    tools_catalog_navigation,
    catalog_navigation::tools_catalog_navigation
);
browser_case!(
    thread_catalog_navigation,
    catalog_navigation::thread_catalog_navigation
);
browser_case!(
    schedules_catalog_navigation,
    catalog_navigation::schedules_catalog_navigation
);
browser_case!(
    workflow_schedules_catalog_navigation,
    catalog_navigation::workflow_schedules_catalog_navigation
);
browser_case!(
    trace_catalog_navigation,
    catalog_navigation::trace_catalog_navigation
);
browser_case!(processors_catalog_opens_loaded_processor, catalog_navigation::processors_catalog_opens_loaded_processor);
browser_case!(agent_workflow_catalog_filters_and_starts_run, catalog_navigation::agent_workflow_catalog_filters_and_starts_run);
browser_case!(agent_workflow_schedule_tab_opens_scoped_schedule, catalog_navigation::agent_workflow_schedule_tab_opens_scoped_schedule);
browser_case!(chats_index_loads_agents, profile_chats::chats_index);
browser_case!(profile_opens_account, profile_chats::profile);
browser_case!(profile_overview_loads_account, profile_chats::overview);
browser_case!(profile_sessions_loads_sessions, profile_chats::sessions);
browser_case!(ask_loads_project_runs, profile_chats::ask);
browser_case!(automation_detail_loaded, web_screens::automation_detail);
browser_case!(chat_detail_loaded, web_screens::chat_detail);
browser_case!(new_chat_loaded, web_screens::new_chat);
browser_case!(insights_retry_loaded, web_screens::insights);
browser_case!(signin_return_destination, web_screens::signin);
browser_case!(
    root_redirects_to_the_first_factory,
    web_screens::root_redirects_to_the_first_factory
);
browser_case!(run_detail_opens_the_run, web_screens::run_detail_opens_the_run);
browser_case!(
    settings_index_redirects_to_account,
    web_screens::settings_index_redirects_to_account
);
browser_case!(
    setup_welcome_opens_the_server_step,
    web_screens::setup_welcome_opens_the_server_step
);
browser_case!(start_selects_a_workflow, web_screens::start_selects_a_workflow);
browser_case!(home_lists_factory_actions, web_screens::home_lists_factory_actions);
browser_case!(playground_agents_list_and_open, web_screens::playground_agents_list_and_open);
browser_case!(playground_agent_detail_loads, web_screens::playground_agent_detail_loads);
browser_case!(playground_thread_loads, web_screens::playground_thread_loads);
browser_case!(dataset_item_versions_loads, web_screens::dataset_item_versions_loads);
browser_case!(dataset_versions_loads, web_screens::dataset_versions_loads);
browser_case!(integrations_loads, web_screens::integrations_loads);
browser_case!(mcp_servers_loads, web_screens::mcp_servers_loads);
browser_case!(processor_executes_selected_phase, web_screens::processor_executes_selected_phase);
browser_case!(experiments_rename_and_delete, data_eval::experiments_crud);
browser_case!(review_queue_and_result_review, data_eval::review_queue);
browser_case!(scorers_create_edit_and_publish, data_eval::scorers_crud);
browser_case!(
    workflow_page_starts_a_run,
    automation_flow::workflow_page_starts_a_run
);
browser_case!(
    workflow_catalog_and_run_navigation,
    automation_flow::workflow_catalog_and_run_navigation
);
browser_case!(
    failed_start_offers_the_prepared_run,
    automation_flow::failed_start_offers_the_prepared_run
);
browser_case!(
    sandbox_project_picker_and_view_tabs,
    automation_flow::sandbox_project_picker_and_view_tabs
);
browser_case!(
    workflow_page_rejects_bad_input,
    automation_flow::workflow_page_rejects_bad_input
);
browser_case!(
    automations_create_edit_and_delete,
    automation_flow::automations_create_edit_and_delete
);
browser_case!(
    automation_form_shows_failure,
    automation_flow::automation_form_shows_failure
);
browser_case!(
    automation_runs_from_the_list,
    automation_flow::automation_runs_from_the_list
);
browser_case!(
    automation_schedule_chip_pauses_and_resumes,
    automation_flow::automation_schedule_chip_pauses_and_resumes
);
browser_case!(
    schedule_detail_toggles,
    automation_flow::schedule_detail_toggles
);
browser_case!(
    variables_create_edit_and_delete,
    settings_skills::variables_create_edit_and_delete
);
browser_case!(
    variable_saved_under_an_existing_name_replaces_it,
    settings_skills::variable_saved_under_an_existing_name_replaces_it
);
browser_case!(
    secrets_create_and_delete,
    settings_skills::secrets_create_and_delete
);
browser_case!(
    secret_file_type_asks_for_a_path,
    settings_skills::secret_file_type_asks_for_a_path
);
browser_case!(
    skill_is_created_edited_and_deleted,
    settings_skills::skill_is_created_edited_and_deleted
);
browser_case!(
    skill_view_copies_into_a_new_skill,
    settings_skills::skill_view_copies_into_a_new_skill
);
browser_case!(
    card_is_created_edited_and_deleted,
    boards_cards::card_is_created_edited_and_deleted
);
browser_case!(
    card_moves_to_another_stage,
    boards_cards::card_moves_to_another_stage
);
browser_case!(
    board_search_narrows_and_clears,
    boards_cards::board_search_narrows_and_clears
);
browser_case!(
    board_sort_reorders_cards,
    boards_cards::board_sort_reorders_cards
);
browser_case!(
    environment_create_edit_and_delete,
    settings_skills::environment_create_edit_and_delete
);
browser_case!(
    mcp_server_create_edit_and_delete,
    settings_skills::mcp_server_create_edit_and_delete
);
browser_case!(
    board_settings_rename_persists,
    boards_cards::board_settings_rename_persists
);
browser_case!(
    board_settings_descriptions_persist,
    boards_cards::board_settings_descriptions_persist
);
browser_case!(
    work_board_reset_restores_the_default,
    boards_cards::work_board_reset_restores_the_default
);
browser_case!(
    card_description_edit_and_discard,
    boards_cards::card_description_edit_and_discard
);
browser_case!(
    board_is_deleted_from_settings,
    boards_cards::board_is_deleted_from_settings
);
browser_case!(
    run_title_archive_and_delete,
    run_actions::run_title_archive_and_delete
);
browser_case!(
    native_question_is_answered,
    native_runs::native_question_is_answered
);
browser_case!(
    native_run_is_cancelled,
    native_runs::native_run_is_cancelled
);
browser_case!(
    new_session_from_a_card_reaches_a_thread,
    sessions::new_session_from_a_card_reaches_a_thread
);
browser_case!(
    session_answers_with_the_scripted_reply,
    sessions::session_answers_with_the_scripted_reply
);
browser_case!(
    create_board_form_creates_a_board,
    boards_cards::create_board_form_creates_a_board
);
browser_case!(
    create_board_form_refuses_a_duplicate_key,
    boards_cards::create_board_form_refuses_a_duplicate_key
);
browser_case!(
    create_board_form_phases_and_cancel,
    boards_cards::create_board_form_phases_and_cancel
);
browser_case!(
    new_factory_wizard_creates_a_project,
    forms::new_factory_wizard_creates_a_project
);
browser_case!(
    onboarding_creates_a_factory,
    forms::onboarding_creates_a_factory
);
browser_case!(
    global_settings_lists_each_factory,
    forms::global_settings_lists_each_factory
);
browser_case!(
    studio_settings_save_connection,
    studio_settings::studio_settings_save_connection
);
browser_case!(
    studio_resources_lists_cards,
    studio_settings::studio_resources_lists_cards
);
browser_case!(
    new_factory_wizard_cancel_returns_home,
    forms::new_factory_wizard_cancel_returns_home
);
browser_case!(
    builder_agent_starter_creates_an_agent,
    forms::builder_agent_starter_creates_an_agent
);
browser_case!(
    signed_in_user_is_sent_on_from_signin,
    forms::signed_in_user_is_sent_on_from_signin
);
browser_case!(
    builder_root_redirects_for_empty_and_populated_projects,
    forms::builder_root_redirects_for_empty_and_populated_projects
);
browser_case!(
    builder_agents_search_star_and_open,
    forms::builder_agents_search_star_and_open
);
browser_case!(
    builder_collections_tabs_search_star_and_open,
    forms::builder_collections_tabs_search_star_and_open
);
browser_case!(
    builder_create_agent_examples_and_back,
    forms::builder_create_agent_examples_and_back
);
browser_case!(
    repository_settings_validate_and_persist,
    settings_skills::repository_settings_validate_and_persist
);
browser_case!(
    theme_preference_survives_reload,
    settings_skills::theme_preference_survives_reload
);
browser_case!(
    settings_skill_create_edit_delete,
    settings_skills::settings_skill_create_edit_delete
);
browser_case!(
    intake_board_order_persists,
    boards_cards::intake_board_order_persists
);
browser_case!(
    intake_controls_switch_toggle_reorder_and_discard,
    boards_cards::intake_controls_switch_toggle_reorder_and_discard
);
browser_case!(
    phase_settings_page_shows_the_phase,
    boards_cards::phase_settings_page_shows_the_phase
);
browser_case!(
    read_screens_show_seeded_data,
    native_runs::read_screens_show_seeded_data
);
browser_case!(
    intake_rule_create_edit_delete,
    boards_cards::intake_rule_create_edit_delete
);
browser_case!(
    builder_agent_full_edit_persists_and_deletes,
    forms::builder_agent_full_edit_persists_and_deletes
);
browser_case!(
    board_and_work_skill_routes_reach_the_settings_skill,
    settings_skills::board_and_work_skill_routes_reach_the_settings_skill
);
browser_case!(
    factory_details_save_and_cancel,
    settings_skills::factory_details_save_and_cancel
);
browser_case!(
    memory_thresholds_save,
    settings_skills::memory_thresholds_save
);
browser_case!(
    github_token_is_stored_and_removed,
    settings_skills::github_token_is_stored_and_removed
);
browser_case!(model_scope_is_saved, settings_skills::model_scope_is_saved);
browser_case!(
    unsupported_workflow_version_is_refused,
    run_actions::unsupported_workflow_version_is_refused
);
browser_case!(
    install_wizard_runs_to_completion,
    install::install_wizard_runs_to_completion
);
browser_case!(
    install_refuses_a_wrong_token,
    install::install_refuses_a_wrong_token
);
browser_case!(
    first_factory_connections_redirects,
    install::first_factory_connections_redirects
);
browser_case!(
    audit_lists_this_projects_events_only,
    data_checks::audit_lists_this_projects_events_only
);
browser_case!(
    audit_filters_narrow_the_listed_events,
    data_checks::audit_filters_narrow_the_listed_events
);
browser_case!(
    audit_load_more_and_retry_recover_the_list,
    data_checks::audit_load_more_and_retry_recover_the_list
);
browser_case!(
    activity_redirects_to_the_factory_home,
    data_checks::activity_redirects_to_the_factory_home
);
browser_case!(
    run_screens_show_the_created_run,
    run_screens::run_screens_show_the_created_run
);
browser_case!(
    canceled_run_is_retried,
    run_screens::canceled_run_is_retried
);
browser_case!(
    library_lists_this_projects_agents_only,
    data_checks::library_lists_this_projects_agents_only
);
browser_case!(
    intake_item_test_and_unsaved_retest,
    boards_cards::intake_item_test_and_unsaved_retest
);
browser_case!(
    verification_review_runs_and_state_survives_reload,
    verification::verification_review_runs_and_state_survives_reload
);
browser_case!(
    run_screens_show_the_runs_own_content,
    run_content::run_screens_show_the_runs_own_content
);
browser_case!(
    runs_list_empty_and_server_error_offer_retry,
    failures::runs_list_empty_and_server_error_offer_retry
);
browser_case!(
    runs_list_lost_connection_offers_retry,
    failures::runs_list_lost_connection_offers_retry
);
browser_case!(
    agents_list_empty_and_server_error_offer_retry,
    failures::agents_list_empty_and_server_error_offer_retry
);
browser_case!(
    workflows_list_server_error_offers_no_empty_list,
    failures::workflows_list_server_error_offers_no_empty_list
);
browser_case!(
    insights_list_this_projects_queries_only,
    data_checks::insights_list_this_projects_queries_only
);
browser_case!(
    templates_list_shows_the_builtin_template,
    data_checks::templates_list_shows_the_builtin_template
);
browser_case!(
    fleet_shows_what_the_server_reports,
    data_checks::fleet_shows_what_the_server_reports
);
browser_case!(
    metrics_show_this_projects_work_in_progress,
    data_checks::metrics_show_this_projects_work_in_progress
);

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs SCARLETT_DIOXUS_UI_DIST, SCARLETT_E2E_SHOTS, SCARLETT_TEST_DISPOSABLE_DB=yes, SCARLETT_PG_TEST_URL and chromedriver"]
async fn install_on_an_empty_database_creates_default() -> anyhow::Result<()> {
    let world = World::start_bare().await?;
    let result = install::install_on_an_empty_database_creates_default(&world).await;
    finish(&world, result).await
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs SCARLETT_DIOXUS_UI_DIST, SCARLETT_E2E_SHOTS, SCARLETT_TEST_DISPOSABLE_DB=yes, SCARLETT_PG_TEST_URL and chromedriver"]
async fn fleet_configured_and_idle_shows_its_capacity() -> anyhow::Result<()> {
    let world = World::start_with_fleet().await?;
    let result = data_checks::fleet_configured_and_idle_shows_its_capacity(&world).await;
    finish(&world, result).await
}

browser_case!(
    fleet_unconfigured_says_it_is_off,
    data_checks::fleet_unconfigured_says_it_is_off
);

browser_case!(
    every_menu_entry_opens_a_working_screen,
    menu::every_menu_entry_opens_a_working_screen
);
browser_case!(
    knowledge_tree_page_search_and_activity,
    knowledge::knowledge_tree_page_search_and_activity
);

browser_case!(
    scorer_view_latest_then_save_keeps_latest,
    regressions::scorer_view_latest_then_save_keeps_latest
);
browser_case!(
    memory_settings_send_no_write_on_open,
    regressions::memory_settings_send_no_write_on_open
);
browser_case!(
    experiment_create_preselects_the_dataset_from_the_link,
    regressions::experiment_create_preselects_the_dataset_from_the_link
);
browser_case!(
    platform_sections_switch_without_a_panic,
    regressions::platform_sections_switch_without_a_panic
);
browser_case!(
    prompt_save_keeps_the_original_variable_schema,
    regressions::prompt_save_keeps_the_original_variable_schema
);
browser_case!(
    new_rule_form_targets_the_board_it_was_opened_on,
    regressions::new_rule_form_targets_the_board_it_was_opened_on
);
browser_case!(
    skill_list_searches_stars_and_opens,
    skills_actions::skill_list_searches_stars_and_opens
);
browser_case!(
    skill_view_edit_toggle_and_favorite,
    skills_actions::skill_view_edit_toggle_and_favorite
);
browser_case!(
    skill_visibility_change_updates_view,
    skills_actions::skill_visibility_change_updates_view
);
browser_case!(
    stored_agent_draft_save_versions_and_activation,
    stored_agents::draft_save_versions_and_activation
);
browser_case!(
    stored_agent_draft_editor_retries_a_failed_load,
    stored_agents::draft_editor_retries_a_failed_load
);
browser_case!(
    prompt_list_searches_and_opens,
    prompts::list_searches_and_opens
);
browser_case!(
    prompt_create_validates_variables_and_opens,
    prompts::create_validates_variables_and_opens_the_prompt
);
browser_case!(
    prompt_versions_publish_and_restore_an_older_version,
    prompts::versions_publish_and_restore_an_older_version
);
browser_case!(prompt_list_sorts_and_pages, prompts::list_sorts_and_pages);
browser_case!(
    prompt_edit_lists_using_agents_and_saves_conditions,
    prompts::edit_lists_using_agents_and_saves_conditions
);
browser_case!(
    prompts_without_a_project_choose_a_project,
    prompts::no_project_offers_a_project_choice
);
browser_case!(
    cms_agent_create_validates_and_opens_the_saved_agent,
    cms_agents::create_validates_and_opens_the_saved_agent
);
browser_case!(
    cms_agent_edit_save_publish_and_restore_versions,
    cms_agents::edit_save_publish_and_restore_versions
);
browser_case!(
    cms_agent_edit_load_failure_and_missing_agent_are_distinct,
    cms_agents::edit_load_failure_and_missing_agent_are_distinct
);
browser_case!(
    cms_agent_create_without_a_project_offers_a_choice,
    cms_agents::create_without_a_project_offers_a_choice
);
