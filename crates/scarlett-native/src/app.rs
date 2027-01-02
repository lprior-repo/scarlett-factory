use crate::fence::{Selection, SelectionFence};
use crate::cost_controls::CostBudgets;
use crate::model::{DailyCost, FlowRun, Goal, Project, RunFilter};
use crate::remote::{ReadState, RecommendationPages, RemoteData, RunPages};
use crate::transport::{LoopbackUrl, format_measure};
use crate::worker::{Command, Message, ProjectData, Worker, current_utc_date};
use makepad_widgets::*;

app_main!(App);

script_mod! {
    use mod.prelude.widgets.*

    mod.widgets.CostRowsBase = #(CostRows::register_widget(vm))
    mod.widgets.CostRows = set_type_default() do mod.widgets.CostRowsBase {
        width: Fill
        height: 380
        flow: Down
        list := PortalList {
            width: Fill
            height: Fill
            flow: Down
            drag_scrolling: true
            scroll_bar: ScrollBar {}
            Row := View {
                width: Fill
                height: Fit
                flow: Down
                padding: Inset { top: 10 bottom: 10 left: 12 right: 12 }
                spacing: 5
                show_bg: true
                draw_bg.color: #x17191d
                title := Label {
                    width: Fill
                    draw_text.color: #xffffff
                    draw_text.text_style: theme.font_bold { font_size: 12 }
                }
                detail := Label {
                    width: Fill
                    draw_text.color: #xb7c3d9
                    draw_text.text_style.font_size: 10
                }
                inspect := Button { text: "Inspect run" visible: false }
            }
        }
    }

    load_all_resources() do #(App::script_component(vm)) {
        ui: Root {
            main_window := Window {
                window.inner_size: vec2(1100, 760)
                window.title: "Scarlett project costs"
                body +: {
                    main := ScrollYView {
                        width: Fill
                        height: Fill
                        flow: Down
                        padding: Inset { top: 20 bottom: 20 left: 20 right: 20 }
                        spacing: 12
                        show_bg: true
                        draw_bg.color: #x101216
                        Label {
                            text: "Scarlett project outcomes and costs"
                            draw_text.color: #xffffff
                            draw_text.text_style: theme.font_bold { font_size: 20 }
                        }
                        controls := View {
                            width: Fill
                            height: Fit
                            flow: Flow.Right { wrap: true }
                            spacing: 10
                            align: { y: 0.5 }
                            project := DropDown {
                                width: 300
                                height: Fit
                                labels: ["Loading projects"]
                            }
                            date := TextInput {
                                width: 150
                                height: Fit
                                text: ""
                                empty_text: "Latest (or YYYY-MM-DD)"
                            }
                            refresh := Button { text: "Refresh" }
                            run_status := DropDown {
                                width: 150
                                height: Fit
                                labels: ["All runs", "Running", "Success", "Failed", "Halted", "Cancelled"]
                            }
                            more_runs := Button { text: "Load more runs" visible: false }
                            recommendation_status := DropDown {
                                width: 150
                                height: Fit
                                labels: ["Pending", "Applied", "Dismissed"]
                            }
                            more_recommendations := Button { text: "Load more recommendations" visible: false }
                            refresh_recommendations := Button { text: "Refresh recommendations" visible: false }
                        }
                        status := Label {
                            width: Fill
                            text: "Loading projects"
                            draw_text.color: #xb7c3d9
                        }
                        project_name := Label {
                            width: Fill
                            text: "No project selected"
                            draw_text.color: #xffffff
                            draw_text.text_style: theme.font_bold { font_size: 16 }
                        }
                        tabs := View {
                            width: Fill
                            height: Fit
                            flow: Down
                            spacing: 8
                            section_label := Label {
                                text: "Goals, daily measures, and flow runs"
                                draw_text.color: #xffffff
                                draw_text.text_style: theme.font_bold { font_size: 14 }
                            }
                            rows := mod.widgets.CostRows {}
                        }
                        budget_panel := Label {
                            width: Fill
                            height: Fit
                            text: "Budgets have not loaded"
                            draw_text.color: #xb7c3d9
                            draw_text.text_style.font_size: 10
                        }
                        routing_panel := Label {
                            width: Fill
                            height: Fit
                            text: "Routing recommendations have not loaded"
                            draw_text.color: #xb7c3d9
                            draw_text.text_style.font_size: 10
                        }
                        run_detail := Label {
                            width: Fill
                            height: Fit
                            text: "Select Inspect run to load its server report."
                            draw_text.color: #xb7c3d9
                            draw_text.text_style.font_size: 10
                        }
                    }
                }
            }
        }
    }
}

#[derive(Script, ScriptHook)]
pub struct App {
    #[live]
    ui: WidgetRef,
    #[rust]
    worker: Option<Worker>,
    #[rust]
    state: ReadState,
    #[rust]
    fence: SelectionFence,
    #[rust]
    selection: Selection,
    #[rust]
    latest_request: u64,
    #[rust]
    latest_projects_request: u64,
    #[rust]
    latest_detail_request: u64,
    #[rust]
    latest_run_page_request: u64,
    #[rust]
    latest_budget_request: u64,
    #[rust]
    latest_recommendation_request: u64,
    #[rust]
    recommendation_pages: RecommendationPages,
    #[rust]
    run_pages: RunPages,
    #[rust]
    projects: Vec<Project>,
    #[rust]
    rows: Vec<RowData>,
    #[rust]
    started: bool,
}

#[derive(Clone)]
enum RowData {
    Goal(Goal),
    Daily(DailyCost),
    Run { project: String, run: FlowRun },
    Message(String),
}

#[derive(Script, ScriptHook, Widget)]
pub struct CostRows {
    #[deref]
    view: View,
    #[rust]
    rows: Vec<RowData>,
}

impl CostRows {
    fn set_rows(&mut self, cx: &mut Cx, rows: Vec<RowData>) {
        self.rows = rows;
        self.redraw(cx);
    }

    fn draw_row(&self, cx: &mut Cx, item: WidgetRef, row: &RowData) {
        item.button(cx, ids!(inspect)).set_visible(cx, matches!(row, RowData::Run { run, .. } if run.kind == "workflow"));
        match row {
            RowData::Goal(goal) => {
                item.label(cx, ids!(title)).set_text(cx, &goal.title);
                let detail = if goal.key_results.is_empty() {
                    "No key results".to_owned()
                } else {
                    goal.key_results
                        .iter()
                        .map(|result| match result.current_percent {
                            Some(current) => format!("{}: {current}% / {}%", result.id, result.target_percent),
                            None => format!("{}: no value / {}%", result.id, result.target_percent),
                        })
                        .collect::<Vec<_>>()
                        .join("; ")
                };
                item.label(cx, ids!(detail)).set_text(cx, &detail);
            }
            RowData::Daily(daily) => {
                item.label(cx, ids!(title)).set_text(cx, &format!("Daily cost {}", daily.date));
                item.label(cx, ids!(detail)).set_text(
                    cx,
                    &format!(
                        "Cost USD: {}; tokens: {}; runs started: {}; runs with cost: {}; runs with tokens: {}",
                        format_measure(&daily.cost_usd),
                        format_measure(&daily.tokens),
                        format_measure(&daily.runs_started),
                        daily.runs_with_cost,
                        daily.runs_with_tokens
                    ),
                );
            }
            RowData::Run { run, .. } => {
                item.label(cx, ids!(title)).set_text(cx, &format!("{} {} {}", run.kind, run.status, run.id));
                let charged = run.charged_micro_usd.as_deref().unwrap_or("unavailable");
                let provider = run.provider_reported_micro_usd.as_deref().unwrap_or("unavailable");
                let input = run.usage.input_tokens.as_deref().unwrap_or("unavailable");
                let output = run.usage.output_tokens.as_deref().unwrap_or("unavailable");
                let cached = run.usage.cached_input_tokens.as_deref().unwrap_or("unavailable");
                let reasoning = run.usage.reasoning_tokens.as_deref().unwrap_or("unavailable");
                let models = if run.models.is_empty() {
                    "unavailable".to_string()
                } else {
                    run.models.join(", ")
                };
                item.label(cx, ids!(detail)).set_text(
                    cx,
                    &format!(
                        "Work item {}; started {}; ended {}; models {}; charged cost {} microUSD (basis {}); provider-reported cost {} microUSD; usage {} known/{} unknown calls {} coverage; input tokens {}; output tokens {}; cached input tokens {}; reasoning tokens {}",
                        run.work_item_id.as_deref().unwrap_or("unavailable"),
                        run.started_at.as_deref().unwrap_or("unavailable"),
                        run.ended_at.as_deref().unwrap_or("unavailable"),
                        models,
                        charged,
                        run.cost_basis,
                        provider,
                        run.usage.known_calls,
                        run.usage.unknown_calls,
                        run.usage.coverage,
                        input,
                        output,
                        cached,
                        reasoning,
                    ),
                );
            }
            RowData::Message(message) => {
                item.label(cx, ids!(title)).set_text(cx, message);
                item.label(cx, ids!(detail)).set_text(cx, "");
            }
        }
    }
}

impl Widget for CostRows {
    fn draw_walk(&mut self, cx: &mut Cx2d, scope: &mut Scope, walk: Walk) -> DrawStep {
        while let Some(item) = self.view.draw_walk(cx, scope, walk).step() {
            if let Some(mut list) = item.as_portal_list().borrow_mut() {
                list.set_item_range(cx, 0, self.rows.len());
                while let Some(index) = list.next_visible_item(cx) {
                    let widget = list.item(cx, index, id!(Row));
                    if let Some(row) = self.rows.get(index) {
                        self.draw_row(cx, widget.clone(), row);
                    }
                    widget.draw_all_unscoped(cx);
                }
            }
        }
        DrawStep::done()
    }

    fn handle_event(&mut self, cx: &mut Cx, event: &Event, scope: &mut Scope) {
        self.view.handle_event(cx, event, scope);
    }
}

impl App {
    fn start_worker(&mut self, cx: &mut Cx) {
        let url = std::env::var("SCARLETT_NATIVE_URL")
            .unwrap_or_else(|_| "http://127.0.0.1:4111".into());
        let bearer_token = match std::env::var("SCARLETT_NATIVE_BEARER_TOKEN") {
            Ok(token) => Some(token),
            Err(std::env::VarError::NotPresent) => None,
            Err(std::env::VarError::NotUnicode(_)) => {
                self.state.projects.failed("SCARLETT_NATIVE_BEARER_TOKEN must be valid UTF-8".into());
                self.sync_labels(cx);
                return;
            }
        };
        match LoopbackUrl::parse(&url)
            .and_then(|url| url.with_bearer_token(bearer_token))
            .and_then(Worker::start)
        {
            Ok(worker) => {
                self.worker = Some(worker);
                self.request_projects();
            }
            Err(error) => self.state.projects.failed(error),
        }
        self.sync_labels(cx);
    }

    fn request_projects(&mut self) {
        self.state.projects.begin_loading();
        self.latest_projects_request = self.fence.next_request();
        if let Some(worker) = &self.worker {
            if let Err(error) = worker.send(Command::Projects {
                request: self.latest_projects_request,
            }) {
                self.state.projects.failed(error);
            }
        }
    }

    fn request_project(&mut self, cx: &mut Cx) {
        let selected = self.ui.drop_down(cx, ids!(project)).selected_item();
        let Some(project_id) = self.projects.get(selected).map(|project| project.id.clone()) else {
            return;
        };
        let date = self.ui.text_input(cx, ids!(date)).text();
        let previous = self.selection.clone();
        self.selection = self.fence.select_project(&project_id);
        if previous.project_id != self.selection.project_id {
            self.state.goals = RemoteData::Idle;
            self.state.daily = RemoteData::Idle;
            self.state.run_detail = RemoteData::Idle;
            self.state.budgets = RemoteData::Idle;
            self.recommendation_pages = RecommendationPages::default();
        }
        self.latest_request = self.fence.next_request();
        self.state.goals.begin_loading();
        self.state.daily.begin_loading();
        let command = Command::Project {
            selection: self.selection.clone(),
            request: self.latest_request,
            project: project_id,
            date,
        };
        if let Some(worker) = &self.worker {
            if let Err(error) = worker.send(command) {
                self.state.goals.failed(error.clone());
                self.state.daily.failed(error);
            }
        }
        self.latest_run_page_request = self.fence.next_request();
        self.run_pages = RunPages::default();
        self.rebuild_rows();
        self.sync_labels(cx);
        self.request_run_page(cx, None);
        self.request_budgets(cx);
        self.request_recommendations(cx, None);
    }

    fn request_budgets(&mut self, cx: &mut Cx) {
        let Some(project) = self.current_project_id(cx) else {
            return;
        };
        self.latest_budget_request = self.fence.next_request();
        self.state.budgets.begin_loading();
        if let Some(worker) = &self.worker {
            if let Err(error) = worker.send(Command::CostBudgets {
                selection: self.selection.clone(),
                request: self.latest_budget_request,
                project,
            }) {
                self.state.budgets.failed(error);
            }
        }
    }

    fn request_recommendations(&mut self, cx: &mut Cx, mut before: Option<String>) {
        let Some(project) = self.current_project_id(cx) else {
            return;
        };
        let status = self.selected_recommendation_status(cx);
        if before.is_none()
            || self.recommendation_pages.selection_project != project
            || self.recommendation_pages.status != status
        {
            self.recommendation_pages.reset(&project, &status);
            before = None;
        }
        if self.recommendation_pages.loading
            || (before.is_some() && before != self.recommendation_pages.next_cursor)
        {
            return;
        }
        self.latest_recommendation_request = self.fence.next_request();
        self.recommendation_pages.begin_page(before.as_deref());
        if let Some(worker) = &self.worker {
            if let Err(error) = worker.send(Command::RoutingRecommendations {
                selection: self.selection.clone(),
                request: self.latest_recommendation_request,
                project,
                status,
                before,
            }) {
                self.recommendation_pages.fail_page(error);
                self.latest_recommendation_request = self.fence.next_request();
            }
        }
        self.sync_labels(cx);
    }

    fn selected_recommendation_status(&self, cx: &mut Cx) -> String {
        match self.ui.drop_down(cx, ids!(recommendation_status)).selected_item() {
            1 => "applied",
            2 => "dismissed",
            _ => "pending",
        }.into()
    }

    fn selected_run_filter(&self, cx: &mut Cx) -> RunFilter {
        let status = match self.ui.drop_down(cx, ids!(run_status)).selected_item() {
            1 => Some("running"),
            2 => Some("success"),
            3 => Some("failed"),
            4 => Some("halted"),
            5 => Some("cancelled"),
            _ => None,
        };
        RunFilter {
            status: status.map(str::to_owned),
            date: self.ui.text_input(cx, ids!(date)).text(),
        }
    }

    fn request_run_page(&mut self, cx: &mut Cx, mut before: Option<String>) {
        let Some(project) = self.current_project_id(cx) else {
            return;
        };
        let filter = self.selected_run_filter(cx);
        if self.run_pages.selection_project != project || !self.run_pages.filter.matches(&filter) {
            self.run_pages.reset(&project, filter.clone());
            self.latest_run_page_request = self.fence.next_request();
            before = None;
        }
        if self.run_pages.loading || (before.is_some() && before != self.run_pages.next_cursor) {
            return;
        }
        self.latest_run_page_request = self.fence.next_request();
        self.run_pages.begin_page();
        if let Some(worker) = &self.worker {
            if let Err(error) = worker.send(Command::RunPage {
                selection: self.selection.clone(),
                request: self.latest_run_page_request,
                project,
                filter,
                before,
            }) {
                self.run_pages.fail_page(error);
            }
        }
        self.rebuild_rows();
        self.sync_labels(cx);
    }

    fn poll_worker(&mut self, cx: &mut Cx) {
        let messages = self.worker.as_ref().map_or_else(Vec::new, Worker::poll);
        for message in messages {
            match message {
                Message::Projects { request, result } => {
                    if request != self.latest_projects_request {
                        continue;
                    }
                    match result {
                        Ok(projects) => {
                            let selected_id = self.selection.project_id.clone();
                            let selected = projects
                                .iter()
                                .position(|project| project.id == selected_id)
                                .unwrap_or(0);
                            self.projects = projects.clone();
                            self.state.projects.loaded(projects);
                            let labels = self.projects.iter().map(|project| project.name.clone()).collect::<Vec<_>>();
                            let dropdown = self.ui.drop_down(cx, ids!(project));
                            dropdown.set_labels(cx, if labels.is_empty() { vec!["No projects".into()] } else { labels });
                            dropdown.set_selected_item(cx, selected);
                            if self.projects.is_empty() {
                                self.selection = self.fence.select_project("");
                                self.latest_request = self.fence.next_request();
                                self.latest_detail_request = self.fence.next_request();
                                self.state.goals = RemoteData::Idle;
                                self.state.daily = RemoteData::Idle;
                                self.state.run_detail = RemoteData::Idle;
                                self.state.budgets = RemoteData::Idle;
                                self.recommendation_pages = RecommendationPages::default();
                                self.run_pages = RunPages::default();
                                self.latest_run_page_request = self.fence.next_request();
                                self.latest_budget_request = self.fence.next_request();
                                self.latest_recommendation_request = self.fence.next_request();
                                self.rows = vec![RowData::Message("No projects are available".into())];
                            } else {
                                self.request_project(cx);
                            }
                        }
                        Err(error) => self.state.projects.failed(format!("{}: {}", error.code, error.message)),
                    }
                }
                Message::Project {
                    selection,
                    request,
                    result,
                } => {
                    if selection != self.selection || request != self.latest_request {
                        continue;
                    }
                    self.apply_project(result);
                    self.rebuild_rows();
                }
                Message::RunPage {
                    selection,
                    request,
                    filter,
                    before,
                    result,
                } => {
                    if selection != self.selection
                        || request != self.latest_run_page_request
                        || !self.run_pages.accepts(&selection.project_id, &filter, before.as_deref())
                    {
                        continue;
                    }
                    match result {
                        Ok((runs, cursor)) => self.run_pages.apply_page(before.as_deref(), runs, cursor),
                        Err(error) => self.run_pages.fail_page(format!("{}: {}", error.code, error.message)),
                    }
                    self.rebuild_rows();
                }
                Message::CostBudgets {
                    selection,
                    request,
                    result,
                } => {
                    if selection == self.selection && request == self.latest_budget_request {
                        apply_result(&mut self.state.budgets, result);
                    }
                }
                Message::RoutingRecommendations {
                    selection,
                    request,
                    status,
                    before,
                    result,
                } => {
                    if selection != self.selection
                        || !self.recommendation_pages.accepts_response(
                            request,
                            self.latest_recommendation_request,
                            &selection.project_id,
                            &status,
                            before.as_deref(),
                        )
                    {
                        continue;
                    }
                    match result {
                        Ok(report) => self.recommendation_pages.apply_page(
                            before.as_deref(),
                            report.recommendations,
                            report.next_cursor,
                        ),
                        Err(error) if before.is_some() && error.code == "invalid_query" => {
                            self.recommendation_pages.list_changed(format!("{}: {}", error.code, error.message));
                        }
                        Err(error) => self.recommendation_pages.fail_page(format!("{}: {}", error.code, error.message)),
                    }
                    self.sync_labels(cx);
                }
                Message::RunDetail {
                    selection,
                    request,
                    result,
                } => {
                    if selection != self.selection || request != self.latest_detail_request {
                        continue;
                    }
                    match result {
                        Ok(report) => self.state.run_detail.loaded(report),
                        Err(error) => self
                            .state
                            .run_detail
                            .failed(format!("{}: {}", error.code, error.message)),
                    }
                }
            }
        }
        self.sync_labels(cx);
    }

    fn apply_project(&mut self, data: ProjectData) {
        apply_result(&mut self.state.goals, data.goals);
        apply_result(&mut self.state.daily, data.daily);
    }

    fn rebuild_rows(&mut self) {
        let mut rows = Vec::new();
        match self.state.goals.value() {
            Some(goals) if goals.is_empty() => rows.push(RowData::Message("No goals for this project".into())),
            Some(goals) => rows.extend(goals.iter().cloned().map(RowData::Goal)),
            None => rows.push(RowData::Message("Goals have not loaded".into())),
        }
        if let Some(daily) = self.state.daily.value() {
            rows.push(RowData::Daily(daily.clone()));
        }
        if self.run_pages.rows.is_empty() && !self.run_pages.loading && self.run_pages.error.is_none() && !self.run_pages.selection_project.is_empty() {
            rows.push(RowData::Message("No flow runs".into()));
        } else {
            let project = self.selection.project_id.clone();
            rows.extend(self.run_pages.rows.iter().cloned().map(|run| RowData::Run { project: project.clone(), run }));
        }
        if self.run_pages.loading {
            rows.push(RowData::Message("Loading flow runs".into()));
        }
        if let Some(error) = &self.run_pages.error {
            rows.push(RowData::Message(format!("Run page failed: {error}; loaded runs retained")));
        }
        self.rows = rows;
    }

    fn current_project_id(&self, cx: &mut Cx) -> Option<String> {
        let selected = self.ui.drop_down(cx, ids!(project)).selected_item();
        self.projects.get(selected).map(|project| project.id.clone())
    }

    fn sync_labels(&mut self, cx: &mut Cx) {
        let status = self
            .state
            .projects
            .error()
            .or_else(|| self.state.goals.error())
            .or_else(|| self.state.daily.error())
            .or_else(|| self.run_pages.error.as_deref())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                if self.state.projects.is_loading()
                    || self.state.goals.is_loading()
                    || self.state.daily.is_loading()
                    || self.run_pages.loading
                {
                    "Loading; previous values remain visible".into()
                } else {
                    "Read-only data from the Scarlett server".into()
                }
            });
        self.ui.label(cx, ids!(status)).set_text(cx, &status);
        let selected = self.ui.drop_down(cx, ids!(project)).selected_item();
        let project_name = self
            .projects
            .get(selected)
            .map(|project| project.name.clone())
            .unwrap_or_else(|| "No project selected".into());
        self.ui.label(cx, ids!(project_name)).set_text(cx, &project_name);
        let detail = self
            .state
            .run_detail
            .error()
            .map(str::to_owned)
            .or_else(|| self.state.run_detail.value().cloned())
            .unwrap_or_else(|| "Select Inspect run to load its server report.".into());
        self.ui.label(cx, ids!(run_detail)).set_text(cx, &detail);
        self.ui.label(cx, ids!(budget_panel)).set_text(cx, &format_budgets(&self.state.budgets));
        self.ui.label(cx, ids!(routing_panel)).set_text(cx, &format_recommendations(&self.recommendation_pages));
        let more = self.ui.button(cx, ids!(more_runs));
        more.set_visible(cx, self.run_pages.next_cursor.is_some());
        more.set_enabled(cx, !self.run_pages.loading);
        let more_recommendations = self.ui.button(cx, ids!(more_recommendations));
        more_recommendations.set_visible(cx, self.recommendation_pages.next_cursor.is_some());
        more_recommendations.set_enabled(cx, !self.recommendation_pages.loading);
        let refresh = self.ui.button(cx, ids!(refresh_recommendations));
        refresh.set_visible(cx, self.recommendation_pages.refresh_required);
        refresh.set_enabled(cx, !self.recommendation_pages.loading);
        if let Some(mut rows) = self.ui.widget(cx, ids!(rows)).borrow_mut::<CostRows>() {
            rows.set_rows(cx, self.rows.clone());
        }
    }

    fn inspect_runs(&mut self, cx: &mut Cx, actions: &Actions) {
        let Some(project_id) = self.current_project_id(cx) else {
            return;
        };
        let list = self.ui.widget(cx, ids!(rows)).portal_list(cx, ids!(list));
        for (index, item) in list.items_with_actions(actions) {
            if !item.button(cx, ids!(inspect)).clicked(actions) {
                continue;
            }
            let Some(RowData::Run { project, run }) = self.rows.get(index) else {
                continue;
            };
            if run.kind != "workflow" || *project != project_id || self.selection.project_id != project_id {
                continue;
            }
            let project_id = project_id.clone();
            self.latest_detail_request = self.fence.next_request();
            self.state.run_detail.begin_loading();
            let command = Command::RunDetail {
                selection: self.selection.clone(),
                request: self.latest_detail_request,
                project: project_id,
                run: run.id.clone(),
            };
            if let Some(worker) = &self.worker {
                if let Err(error) = worker.send(command) {
                    self.state.run_detail.failed(error);
                }
            }
        }
    }
}

fn format_budgets(remote: &RemoteData<CostBudgets>) -> String {
    if let Some(error) = remote.error() {
        return format!("Budgets: {error}");
    }
    if remote.is_loading() {
        return "Budgets: loading".into();
    }
    let Some(report) = remote.value() else {
        return "Budgets: not loaded".into();
    };
    if report.budgets.is_empty() {
        return format!("Budgets: none (revision {}, as of {})", report.revision, report.as_of);
    }
    let rows = report.budgets.iter().map(|budget| {
        let spent = budget.spent.as_deref().unwrap_or("coverage unavailable");
        let reserved = budget.reserved.as_deref().unwrap_or("coverage unavailable");
        let remaining = budget.remaining.as_deref().unwrap_or("coverage unavailable");
        format!(
            "{} | {} | {} {} | limit {} {} | spent {} (of which reserved {}) | remaining {} | {} | goal {} | updated {}",
            budget.budget_id,
            budget.tier,
            budget.period,
            budget.unit,
            budget.limit,
            budget.unit,
            spent,
            reserved,
            remaining,
            budget.state,
            budget.goal_id.as_deref().unwrap_or("none"),
            budget.updated_at,
        )
    }).collect::<Vec<_>>().join("\n");
    format!("Budgets revision {} as of {}:\n{}", report.revision, report.as_of, rows)
}

fn format_recommendations(pages: &RecommendationPages) -> String {
    let mut text = if pages.rows.is_empty() && !pages.loaded {
        if pages.loading {
            "Routing recommendations: loading".into()
        } else if let Some(error) = &pages.error {
            format!("Routing recommendations: {error}")
        } else {
            "Routing recommendations: not loaded".into()
        }
    } else if pages.rows.is_empty() {
        "Routing recommendations: none for this status".into()
    } else {
        let rows = pages.rows.iter().map(|recommendation| {
        let evidence = &recommendation.evidence;
        let spend = evidence.spend_micro_usd.as_deref().unwrap_or("unavailable");
        let cost = evidence.cost_per_outcome_micro_usd.as_deref().unwrap_or("unavailable");
        let points = evidence.outcome_points.as_deref().unwrap_or("unavailable");
        let escalation = evidence.escalation_rate.map_or_else(|| "unavailable".into(), |value| value.to_string());
        let current_tier = recommendation.current.tier.as_deref().unwrap_or("tier unavailable");
        let proposed_tier = recommendation.proposed.tier.as_deref().unwrap_or("tier unavailable");
        format!(
            "{} rev {} {} | {} {} | {} {} -> {} {} | reasons {} | {}..{} samples {} escalation {} spend {} cost/outcome {} points {}\n{}",
            recommendation.recommendation_id,
            recommendation.revision,
            recommendation.status,
            recommendation.task_type,
            recommendation.repo_area.as_deref().unwrap_or("all areas"),
            current_tier,
            recommendation.current.model.as_deref().unwrap_or("model unavailable"),
            proposed_tier,
            recommendation.proposed.model.as_deref().unwrap_or("model unavailable"),
            recommendation.reason_codes.join(","),
            evidence.from.as_deref().unwrap_or("unavailable"),
            evidence.to.as_deref().unwrap_or("unavailable"),
            evidence.samples,
            escalation,
            spend,
            cost,
            points,
            recommendation.created_at,
        )
        }).collect::<Vec<_>>().join("\n");
        format!("Routing recommendations:\n{}", rows)
    };
    if pages.loading && pages.loaded {
        text.push_str("\nLoading more recommendations; loaded rows retained");
    }
    if let Some(error) = &pages.error {
        if pages.loaded {
            text.push_str(&format!("\n{}", error));
        }
    }
    if pages.refresh_required {
        text.push_str("\nThe list changed; loaded rows retained. Refresh recommendations from the top.");
    }
    text
}

fn apply_result<T: Clone>(remote: &mut RemoteData<T>, result: Result<T, crate::model::ApiError>) {
    match result {
        Ok(value) => remote.loaded(value),
        Err(error) => remote.failed(format!("{}: {}", error.code, error.message)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cost_controls::{Budget, Recommendation};

    #[test]
    fn panels_distinguish_loading_empty_and_errors() {
        let mut budgets = RemoteData::default();
        assert_eq!(format_budgets(&budgets), "Budgets: not loaded");
        budgets.begin_loading();
        assert_eq!(format_budgets(&budgets), "Budgets: loading");
        budgets.loaded(CostBudgets {
            project_id: "p1".into(),
            revision: 2,
            budgets: vec![],
            as_of: "now".into(),
        });
        assert_eq!(format_budgets(&budgets), "Budgets: none (revision 2, as of now)");
        budgets.failed("offline".into());
        assert_eq!(format_budgets(&budgets), "Budgets: offline");
        let mut recommendations = RecommendationPages::default();
        recommendations.reset("p1", "pending");
        recommendations.apply_page(None, vec![], None);
        assert_eq!(format_recommendations(&recommendations), "Routing recommendations: none for this status");
        recommendations.begin_page(None);
        recommendations.fail_page("offline".into());
        assert!(format_recommendations(&recommendations).contains("offline"));
    }

    #[test]
    fn panels_render_nullable_values_without_fabricating_measurements() {
        let budgets = RemoteData::Ready(CostBudgets {
            project_id: "p1".into(),
            revision: 2,
            budgets: vec![Budget {
                budget_id: "b1".into(),
                tier: "cheap".into(),
                unit: "microUsd".into(),
                period: "daily".into(),
                limit: "1000".into(),
                state: "active".into(),
                updated_at: "now".into(),
                ..Budget::default()
            }],
            as_of: "now".into(),
        });
        let text = format_budgets(&budgets);
        assert!(text.contains("coverage unavailable"));
        assert!(text.contains("goal none"));
        let mut recommendations = RecommendationPages::default();
        recommendations.reset("p1", "pending");
        recommendations.apply_page(None, vec![Recommendation::default()], None);
        let text = format_recommendations(&recommendations);
        assert!(text.contains("spend unavailable"));
        recommendations.list_changed("invalid_query".into());
        let text = format_recommendations(&recommendations);
        assert!(text.contains("loaded rows retained"));
        assert!(text.contains("Refresh recommendations from the top"));
    }
}

impl MatchEvent for App {
    fn handle_actions(&mut self, cx: &mut Cx, actions: &Actions) {
        if self.ui.button(cx, ids!(refresh)).clicked(actions) {
            self.request_projects();
        }
        if self
            .ui
            .drop_down(cx, ids!(project))
            .selected(actions)
            .is_some()
        {
            self.request_project(cx);
        }
        if let Some((date, _)) = self.ui.text_input(cx, ids!(date)).returned(actions) {
            self.ui.text_input(cx, ids!(date)).set_text(cx, &date);
            self.request_project(cx);
        }
        if self.ui.drop_down(cx, ids!(run_status)).selected(actions).is_some() {
            self.request_run_page(cx, None);
        }
        if self.ui.drop_down(cx, ids!(recommendation_status)).selected(actions).is_some() {
            self.request_recommendations(cx, None);
        }
        if self.ui.button(cx, ids!(more_runs)).clicked(actions) {
            let cursor = self.run_pages.next_cursor.clone();
            self.request_run_page(cx, cursor);
        }
        if self.ui.button(cx, ids!(more_recommendations)).clicked(actions) {
            let cursor = self.recommendation_pages.next_cursor.clone();
            self.request_recommendations(cx, cursor);
        }
        if self.ui.button(cx, ids!(refresh_recommendations)).clicked(actions) {
            self.request_recommendations(cx, None);
        }
        self.inspect_runs(cx, actions);
    }
}

impl AppMain for App {
    fn script_mod(vm: &mut ScriptVm) -> ScriptValue {
        makepad_widgets::script_mod(vm);
        self::script_mod(vm)
    }

    fn handle_event(&mut self, cx: &mut Cx, event: &Event) {
        if matches!(event, Event::Startup) && !self.started {
            self.started = true;
            self.ui.text_input(cx, ids!(date)).set_text(cx, &current_utc_date());
            self.start_worker(cx);
        }
        if matches!(event, Event::Signal) {
            self.poll_worker(cx);
        }
        self.match_event(cx, event);
        self.ui.handle_event(cx, event, &mut Scope::empty());
    }
}
