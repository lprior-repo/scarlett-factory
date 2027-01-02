use dioxus::prelude::*;

use super::{
    actions::{self, Action, Busy},
    client::{self, Failure},
    entities::{AgentsSection, ScorersSection, WorkflowsSection},
    information::InformationSection,
    instructions::InstructionsSection,
    memory_page::MemorySection,
    routes::Place,
    section::Section,
    session::{ProjectChange, Session, Viewing},
    skills::SkillsSection,
    tools::ToolsSection,
    variables::VariablesSection,
    versions::VersionPanel,
    widgets::{Confirm, Editor, Problem, Toasts},
};
use crate::ui::{Button, Icon};

#[derive(Clone, PartialEq)]
enum Phase {
    Loading,
    Ready,
    Failed(Failure),
}

#[component]
pub(super) fn AgentEditor(place: Place) -> Element {
    let shown = match &place.agent {
        Some(agent) => agent.clone(),
        None => String::new(),
    };
    rsx! {
        for agent in [shown] {
            Workbench { key: "{agent}", place: place.clone() }
        }
    }
}

fn use_agent_loading(
    editor: Editor,
    agent: Option<String>,
    mut session: Signal<Session>,
    mut phase: Signal<Phase>,
    request: Signal<u32>,
    mut attempt: Signal<u32>,
) {
    use_effect(move || {
        request();
        let Some(agent) = agent.clone() else {
            return;
        };
        attempt += 1;
        let started = *attempt.peek();
        phase.set(Phase::Loading);
        spawn(async move {
            let net = editor.net();
            let result = client::load(&net, &agent).await;
            if *attempt.peek() != started || session.peek().project != net.project {
                return;
            }
            match result {
                Ok(loaded) => {
                    session.set(Session::edit(&net.project, &agent, loaded));
                    phase.set(Phase::Ready);
                }
                Err(failure) => phase.set(Phase::Failed(failure)),
            }
        });
    });
}

fn use_project_switch(project: String, mut session: Signal<Session>, mut request: Signal<u32>) {
    use_effect(use_reactive!(|project| {
        let state = session.peek();
        let settled = state.project == project && state.wanted_project.is_none();
        drop(state);
        if !settled && session.write().request_project(&project) == ProjectChange::Switched {
            request += 1;
        }
    }));
}

#[derive(Clone, Copy)]
struct VersionLoading {
    editor: Editor,
    agent: Option<String>,
    session: Signal<Session>,
    phase: Signal<Phase>,
    failure: Signal<Option<Failure>>,
    request: Signal<u32>,
    attempt: Signal<u32>,
    wanted_version: Signal<Option<String>>,
    agent_attempt: Signal<u32>,
}

fn use_version_loading(loading: VersionLoading, wanted: Option<String>) {
    let VersionLoading {
        editor,
        agent,
        mut session,
        phase,
        mut failure,
        request,
        mut attempt,
        mut wanted_version,
        agent_attempt,
    } = loading;
    use_effect(use_reactive!(|wanted| {
        request();
        if phase() != Phase::Ready {
            return;
        }
        failure.set(None);
        let state = session.peek();
        let wanted = wanted.filter(|wanted| Some(wanted) != state.base.as_ref());
        wanted_version.set(wanted.clone());
        let seen = state.viewing.as_ref().map(|viewing| &viewing.version);
        if seen == wanted.as_ref() {
            return;
        }
        drop(state);
        session.write().viewing = None;
        let (Some(version), Some(agent)) = (wanted, agent.clone()) else {
            return;
        };
        attempt += 1;
        let asked = *attempt.peek();
        let started = *agent_attempt.peek();
        spawn(async move {
            let net = editor.net();
            let result = client::load_version(&net, &agent, &version).await;
            if *agent_attempt.peek() != started
                || *attempt.peek() != asked
                || wanted_version.peek().as_ref() != Some(&version)
                || session.peek().project != net.project
            {
                return;
            }
            match result {
                Ok(draft) => session.write().viewing = Some(Viewing { version, draft }),
                Err(error) => failure.set(Some(error)),
            }
        });
    }));
}

fn phase_body(
    place: Place,
    phase: Phase,
    mut request: Signal<u32>,
    version_failure: Signal<Option<Failure>>,
    mut version_request: Signal<u32>,
) -> Element {
    match phase {
        Phase::Loading => {
            rsx! { main { class: "cms-message", p { class: "muted", role: "status", "Loading agent..." } } }
        }
        Phase::Failed(Failure {
            status: Some(404), ..
        }) => rsx! {
            main { class: "cms-message",
                crate::ui::EmptyState { title: "Agent not found",
                    description: "This agent does not exist in the selected project.",
                    child: rsx! { Link { to: Place { agent: None, version: None, ..place.clone() }.route(), class: "action", "Create an agent" } },
                }
            }
        },
        Phase::Failed(failure) => rsx! {
            main { class: "cms-message",
                Problem { failure, what: "this agent", retry: move |()| request += 1 }
            }
        },
        Phase::Ready => {
            rsx! { Editing { place, version_failure,
            retry_version: move |()| version_request += 1, reload: move |()| request += 1 } }
        }
    }
}

#[component]
fn Workbench(place: Place) -> Element {
    let mut session = use_signal(|| Session::create(&place.project));
    let editor = use_context_provider(|| Editor { session });
    let agent = use_hook(|| place.agent.clone());
    let mut phase = use_signal(|| {
        if agent.is_some() {
            Phase::Loading
        } else {
            Phase::Ready
        }
    });
    let mut request = use_signal(|| 0_u32);
    let mut attempt = use_signal(|| 0_u32);
    use_agent_loading(editor, agent.clone(), session, phase, request, attempt);
    use_project_switch(place.project.clone(), session, request);
    let mut version_failure = use_signal(|| None::<Failure>);
    let mut version_request = use_signal(|| 0_u32);
    let mut version_attempt = use_signal(|| 0_u32);
    let mut wanted_version = use_signal(|| None::<String>);
    use_version_loading(
        VersionLoading {
            editor,
            agent: agent.clone(),
            session,
            phase,
            failure: version_failure,
            request: version_request,
            attempt: version_attempt,
            wanted_version,
            agent_attempt: attempt,
        },
        place.version.clone(),
    );
    let body = phase_body(
        place.clone(),
        phase(),
        request,
        version_failure,
        version_request,
    );
    let held = session.read().project.clone();
    rsx! {
        {body}
        if let Some(wanted) = session.read().wanted_project.clone() {
            Confirm { title: "Discard your unsaved changes?",
                description: "Switching to project {wanted} clears the edits you have not saved.",
                action: "Discard and switch",
                on_confirm: move |()| if session.write().confirm_project() { request += 1; },
                on_close: move |()| {
                    session.write().wanted_project = None;
                    navigator().replace(Place { project: held.clone(), ..place.clone() }.route());
                },
            }
        }
        Toasts {}
    }
}

fn busy_for(action: &Action) -> Busy {
    match action {
        Action::Create | Action::Save { .. } => Busy::Saving,
        Action::Publish => Busy::Publishing,
        Action::Restore(_) => Busy::Restoring,
    }
}

fn agent_name(place: &Place) -> String {
    match &place.agent {
        Some(agent) => agent.clone(),
        None => String::new(),
    }
}

async fn perform_action(
    editor: Editor,
    place: Place,
    action: Action,
    message: Signal<String>,
    mut busy: Signal<Busy>,
) {
    let agent = agent_name(&place);
    match action {
        Action::Create => actions::create(editor, place).await,
        Action::Save { overwrite } => {
            let note = message.peek().clone();
            if actions::save(editor, place, agent, note, overwrite).await {
                message.set(String::new());
            }
        }
        Action::Publish => actions::publish(editor, place, agent).await,
        Action::Restore(version) => {
            actions::restore(editor, place, agent, version).await;
        }
    }
    busy.set(Busy::Idle);
}

#[component]
fn SectionStatus(
    place: Place,
    previous: bool,
    waiting: bool,
    version_failure: Signal<Option<Failure>>,
    retry_version: EventHandler<()>,
) -> Element {
    rsx! {
        if let Some(failure) = version_failure() {
            Problem { failure, what: "this version", retry: move |()| retry_version.call(()) }
        } else if waiting {
            p { class: "muted", role: "status", "Loading version..." }
        } else {
            fieldset { class: "cms-plain cms-section", disabled: previous, aria_label: place.section.label(),
                SectionBody { section: place.section }
            }
        }
    }
}

#[component]
fn Editing(
    place: Place,
    version_failure: Signal<Option<Failure>>,
    retry_version: EventHandler<()>,
    reload: EventHandler<()>,
) -> Element {
    let editor = use_context::<Editor>();
    let session = editor.session;
    let mut busy = use_signal(|| Busy::Idle);
    let mut message = use_signal(String::new);
    let current = place.clone();
    let run = use_callback(move |action: Action| {
        if busy() != Busy::Idle {
            return;
        }
        let place = current.clone();
        busy.set(busy_for(&action));
        spawn(perform_action(editor, place, action, message, busy));
    });
    let state = session.read();
    let previous = place
        .version
        .as_ref()
        .is_some_and(|version| Some(version) != state.base.as_ref());
    let waiting = previous && state.viewing.is_none();
    let editing = place.agent.is_some();
    rsx! {
        div { class: if editing { "cms-editor" } else { "cms-editor creating" },
            Header { place: place.clone(), busy, message, previous, run }
            SectionNav { place: place.clone() }
            main { class: "cms-main", id: "cms-main",
                if previous { PreviousVersion { place: place.clone(), busy, run } }
                if state.conflict { Conflict { busy, run, reload } }
                SectionStatus { place: place.clone(), previous, waiting, version_failure, retry_version }
                BottomBar { place: place.clone(), busy, run }
            }
            if editing { VersionPanel { place: place.clone() } }
        }
    }
}

#[component]
fn SectionBody(section: Section) -> Element {
    match section {
        Section::Information => rsx! { InformationSection {} },
        Section::Instructions => rsx! { InstructionsSection {} },
        Section::Tools => rsx! { ToolsSection {} },
        Section::Agents => rsx! { AgentsSection {} },
        Section::Scorers => rsx! { ScorersSection {} },
        Section::Workflows => rsx! { WorkflowsSection {} },
        Section::Skills => rsx! { SkillsSection {} },
        Section::Memory => rsx! { MemorySection {} },
        Section::Variables => rsx! { VariablesSection {} },
    }
}

#[component]
fn Header(
    place: Place,
    busy: Signal<Busy>,
    message: Signal<String>,
    previous: bool,
    run: EventHandler<Action>,
) -> Element {
    let session = use_context::<Editor>().session;
    let state = session.read();
    let working = busy() != Busy::Idle;
    let dirty = state.is_dirty();
    let unpublished = state.has_unpublished();
    if place.agent.is_none() {
        return rsx! {
            header { class: "cms-header",
                h1 { "Create an agent" }
                CreateButton { busy, run }
            }
        };
    }
    rsx! {
        header { class: "cms-header",
            div { class: "cms-heading",
                h1 { "{state.saved.name}" }
                if dirty { span { class: "cms-badge warn", role: "status", "Unsaved changes" } }
                else if unpublished { span { class: "cms-badge warn", role: "status", "Unpublished changes" } }
            }
            if !previous {
                form { class: "actions",
                    onsubmit: move |event| {
                        event.prevent_default();
                        if dirty { run.call(Action::Save { overwrite: false }); }
                    },
                    input { aria_label: "Change message (optional)", placeholder: "Change message (optional)", maxlength: 500, disabled: !dirty,
                        value: "{message}", oninput: move |event| message.set(event.value()),
                    }
                    Button { submit: true, disabled: working || !dirty, if busy() == Busy::Saving { "Saving..." } else { "Save" } }
                    Button { primary: true, icon: Icon::Done, disabled: working || dirty || !unpublished,
                        onclick: move |_| run.call(Action::Publish),
                        if busy() == Busy::Publishing { "Publishing..." } else { "Publish" }
                    }
                }
            }
        }
    }
}

#[component]
fn CreateButton(busy: Signal<Busy>, run: EventHandler<Action>) -> Element {
    rsx! {
        Button { primary: true, icon: Icon::Done, disabled: busy() != Busy::Idle,
            onclick: move |_| run.call(Action::Create),
            if busy() == Busy::Idle { "Create agent" } else { "Creating..." }
        }
    }
}

#[component]
fn SectionNav(place: Place) -> Element {
    let session = use_context::<Editor>().session;
    let state = session.read();
    let draft = state.shown();
    rsx! {
        nav { class: "cms-nav", aria_label: "Agent sections",
            ol {
                for section in Section::ALL {
                    li { key: "{section.label()}",
                        Link { to: place.at(section), aria_current: if section == place.section { "step" } else { "false" },
                            strong { "{section.label()}" }
                            span { class: if section.is_done(draft) { "muted" } else { "warning" }, {section.summary(draft)} }
                        }
                    }
                }
            }
        }
    }
}

#[component]
fn BottomBar(place: Place, busy: Signal<Busy>, run: EventHandler<Action>) -> Element {
    let session = use_context::<Editor>().session;
    let done = Section::required_done(session.read().shown());
    let back = place
        .section
        .previous()
        .map(|section| (section, place.at(section)));
    let next = place
        .section
        .next()
        .map(|section| (section, place.at(section)));
    rsx! {
        footer { class: "cms-bottom",
            if let Some((section, to)) = back {
                Link { to, class: "action", "Previous: {section.label()}" }
            } else { span {} }
            if let Some((section, to)) = next {
                Button { primary: true, disabled: !done, onclick: move |_| { navigator().push(to.clone()); }, "Next: {section.label()}" }
            } else if place.agent.is_none() {
                CreateButton { busy, run }
            }
        }
    }
}

#[component]
fn PreviousVersion(place: Place, busy: Signal<Busy>, run: EventHandler<Action>) -> Element {
    let session = use_context::<Editor>().session;
    let mut asking = use_signal(|| false);
    let state = session.read();
    let Some(version) = place.version.clone() else {
        return rsx! {};
    };
    let ready = state.viewing.is_some() && busy() == Busy::Idle;
    let published = state.active.as_ref() == Some(&version);
    let description = if state.is_dirty() {
        "Your unsaved edits will be replaced by this version, which becomes the newest draft."
    } else {
        "This version becomes the newest draft. Nothing is published until you choose to."
    };
    rsx! {
        section { class: "cms-notice", aria_label: "Previous version",
            strong { "This is a previous version" }
            p { "You are seeing a specific version of the agent." }
            div { class: "actions",
                Link { to: place.with_version(None), class: "action", "View latest version" }
                Button { disabled: !ready, onclick: move |_| asking.set(true), if busy() == Busy::Restoring { "Restoring..." } else { "Restore this version" } }
                Button { primary: true, disabled: !ready || published, onclick: move |_| run.call(Action::Publish),
                    if busy() == Busy::Publishing { "Publishing..." } else { "Publish this version" }
                }
            }
        }
        if asking() {
            Confirm { title: "Restore this version?", description, action: "Restore version",
                on_close: move |()| asking.set(false),
                on_confirm: move |()| {
                    asking.set(false);
                    run.call(Action::Restore(version.clone()));
                },
            }
        }
    }
}

#[component]
fn Conflict(busy: Signal<Busy>, run: EventHandler<Action>, reload: EventHandler<()>) -> Element {
    let mut session = use_context::<Editor>().session;
    let dirty = session.read().is_dirty();
    let working = busy() != Busy::Idle;
    rsx! {
        section { class: "cms-notice warn", role: "alert",
            strong { "This agent changed since you opened it" }
            p { if dirty { "Someone saved a newer version. Your edits are still here and have not been saved." } else { "Someone saved a newer version. Load it before you publish." } }
            div { class: "actions",
                Button { disabled: working, onclick: move |_| reload.call(()), if dirty { "Discard my edits and load latest" } else { "Load latest version" } }
                if dirty {
                    Button { disabled: working, onclick: move |_| run.call(Action::Save { overwrite: true }), "Save my edits anyway" }
                }
                Button { onclick: move |_| session.write().conflict = false, "Keep editing" }
            }
        }
    }
}
