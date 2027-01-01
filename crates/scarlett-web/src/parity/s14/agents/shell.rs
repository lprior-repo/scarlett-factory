use dioxus::prelude::*;

use super::{
    actions::{self, Busy},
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
    let toasts = use_signal(Vec::new);
    let shown = place.agent.clone().unwrap_or_default();
    rsx! {
        for agent in [shown] {
            Workbench { key: "{agent}", place: place.clone(), toasts }
        }
    }
}

#[component]
fn Workbench(place: Place, toasts: Signal<Vec<super::widgets::Toast>>) -> Element {
    let mut session = use_signal(|| Session::create(&place.project));
    let editor = use_context_provider(|| Editor { session, toasts });
    let agent = use_hook(|| place.agent.clone());
    let mut phase = use_signal(|| {
        if agent.is_some() {
            Phase::Loading
        } else {
            Phase::Ready
        }
    });
    let mut attempt = use_signal(|| 0_u32);
    let loaded_agent = agent.clone();
    use_effect(move || {
        let started = attempt();
        let Some(agent) = loaded_agent.clone() else {
            return;
        };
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
    let project = place.project.clone();
    use_effect(use_reactive!(|project| {
        let state = session.peek();
        let settled = state.project == project && state.wanted_project.is_none();
        drop(state);
        if !settled && session.write().request_project(&project) == ProjectChange::Switched {
            attempt += 1;
        }
    }));
    let mut version_failure = use_signal(|| None::<Failure>);
    let wanted = place.version.clone();
    let viewed_agent = agent.clone();
    use_effect(use_reactive!(|wanted| {
        if phase() != Phase::Ready {
            return;
        }
        version_failure.set(None);
        let state = session.peek();
        let wanted = wanted.filter(|wanted| Some(wanted) != state.base.as_ref());
        let seen = state.viewing.as_ref().map(|viewing| &viewing.version);
        if seen == wanted.as_ref() {
            return;
        }
        drop(state);
        session.write().viewing = None;
        let (Some(version), Some(agent)) = (wanted, viewed_agent.clone()) else {
            return;
        };
        let asked = *attempt.peek();
        spawn(async move {
            let net = editor.net();
            let result = client::load_version(&net, &agent, &version).await;
            if *attempt.peek() != asked || session.peek().project != net.project {
                return;
            }
            match result {
                Ok(draft) => session.write().viewing = Some(Viewing { version, draft }),
                Err(failure) => version_failure.set(Some(failure)),
            }
        });
    }));
    let body = match phase() {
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
                Problem { failure, what: "this agent", retry: move |()| attempt += 1 }
            }
        },
        Phase::Ready => {
            rsx! { Editing { place: place.clone(), version_failure, reload: move |()| attempt += 1 } }
        }
    };
    let held = session.read().project.clone();
    rsx! {
        {body}
        if let Some(wanted) = session.read().wanted_project.clone() {
            Confirm { title: "Discard your unsaved changes?",
                description: "Switching to project {wanted} clears the edits you have not saved.",
                action: "Discard and switch",
                on_confirm: move |()| if session.write().confirm_project() { attempt += 1; },
                on_close: move |()| {
                    session.write().wanted_project = None;
                    navigator().replace(Place { project: held.clone(), ..place.clone() }.route());
                },
            }
        }
        Toasts {}
    }
}

#[component]
fn Editing(
    place: Place,
    version_failure: Signal<Option<Failure>>,
    reload: EventHandler<()>,
) -> Element {
    let session = use_context::<Editor>().session;
    let busy = use_signal(|| Busy::Idle);
    let state = session.read();
    let previous = place
        .version
        .as_ref()
        .is_some_and(|version| Some(version) != state.base.as_ref());
    let waiting = previous && state.viewing.is_none();
    let editing = place.agent.is_some();
    rsx! {
        div { class: if editing { "cms-editor" } else { "cms-editor creating" },
            Header { place: place.clone(), busy, previous }
            SectionNav { place: place.clone() }
            main { class: "cms-main", id: "cms-main",
                if previous { PreviousVersion { place: place.clone(), busy } }
                if state.conflict { Conflict { place: place.clone(), busy, reload } }
                if let Some(failure) = version_failure() {
                    Problem { failure, what: "this version", retry: move |()| reload.call(()) }
                } else if waiting {
                    p { class: "muted", role: "status", "Loading version..." }
                } else {
                    fieldset { class: "cms-plain cms-section", disabled: previous, aria_label: place.section.label(),
                        SectionBody { section: place.section }
                    }
                }
                BottomBar { place: place.clone(), busy }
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
fn Header(place: Place, busy: Signal<Busy>, previous: bool) -> Element {
    let editor = use_context::<Editor>();
    let state = editor.session.read();
    let mut message = use_signal(String::new);
    let working = busy() != Busy::Idle;
    let dirty = state.is_dirty();
    let unpublished = state.has_unpublished();
    let name = state.saved.name.clone();
    let Some(agent) = place.agent.clone() else {
        return rsx! {
            header { class: "cms-header",
                h1 { "Create an agent" }
                CreateButton { place, busy }
            }
        };
    };
    let publisher = agent.clone();
    let publish_place = place.clone();
    rsx! {
        header { class: "cms-header",
            div { class: "cms-heading",
                h1 { "{name}" }
                if dirty { span { class: "cms-badge warn", role: "status", "Unsaved changes" } }
                else if unpublished { span { class: "cms-badge warn", role: "status", "Unpublished changes" } }
            }
            if !previous {
                form { class: "actions",
                    onsubmit: move |event| {
                        event.prevent_default();
                        if working || !dirty { return; }
                        let (place, agent) = (place.clone(), agent.clone());
                        busy.set(Busy::Saving);
                        spawn(async move {
                            if actions::save(editor, place, agent, message(), false).await { message.set(String::new()); }
                            busy.set(Busy::Idle);
                        });
                    },
                    input { aria_label: "Change message (optional)", placeholder: "Change message (optional)", maxlength: 500, disabled: !dirty,
                        value: "{message}", oninput: move |event| message.set(event.value()),
                    }
                    Button { submit: true, disabled: working || !dirty, if busy() == Busy::Saving { "Saving..." } else { "Save" } }
                    Button { primary: true, icon: Icon::Done, disabled: working || dirty || !unpublished,
                        onclick: move |_| {
                            let (place, agent) = (publish_place.clone(), publisher.clone());
                            busy.set(Busy::Publishing);
                            spawn(async move { actions::publish(editor, place, agent).await; busy.set(Busy::Idle); });
                        },
                        if busy() == Busy::Publishing { "Publishing..." } else { "Publish" }
                    }
                }
            }
        }
    }
}

#[component]
fn CreateButton(place: Place, busy: Signal<Busy>) -> Element {
    let editor = use_context::<Editor>();
    rsx! {
        Button { primary: true, icon: Icon::Done, disabled: busy() != Busy::Idle,
            onclick: move |_| {
                let place = place.clone();
                busy.set(Busy::Saving);
                spawn(async move { actions::create(editor, place).await; busy.set(Busy::Idle); });
            },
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
fn BottomBar(place: Place, busy: Signal<Busy>) -> Element {
    let session = use_context::<Editor>().session;
    let done = place.section.is_done(session.read().shown());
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
                CreateButton { place, busy }
            }
        }
    }
}

#[component]
fn PreviousVersion(place: Place, busy: Signal<Busy>) -> Element {
    let editor = use_context::<Editor>();
    let mut asking = use_signal(|| false);
    let state = editor.session.read();
    let (Some(agent), Some(version)) = (place.agent.clone(), place.version.clone()) else {
        return rsx! {};
    };
    let ready = state.viewing.is_some() && busy() == Busy::Idle;
    let published = state.active.as_ref() == Some(&version);
    let description = if state.is_dirty() {
        "Your unsaved edits will be replaced by this version, which becomes the newest draft."
    } else {
        "This version becomes the newest draft. Nothing is published until you choose to."
    };
    let latest = place.with_version(None);
    let (publish_place, publisher) = (place.clone(), agent.clone());
    rsx! {
        section { class: "cms-notice", aria_label: "Previous version",
            strong { "This is a previous version" }
            p { "You are seeing a specific version of the agent." }
            div { class: "actions",
                Link { to: latest, class: "action", "View latest version" }
                Button { disabled: !ready, onclick: move |_| asking.set(true), if busy() == Busy::Restoring { "Restoring..." } else { "Restore this version" } }
                Button { primary: true, disabled: !ready || published,
                    onclick: move |_| {
                        let (place, agent) = (publish_place.clone(), publisher.clone());
                        busy.set(Busy::Publishing);
                        spawn(async move { actions::publish(editor, place, agent).await; busy.set(Busy::Idle); });
                    },
                    if busy() == Busy::Publishing { "Publishing..." } else { "Publish this version" }
                }
            }
        }
        if asking() {
            Confirm { title: "Restore this version?", description, action: "Restore version",
                on_close: move |()| asking.set(false),
                on_confirm: move |()| {
                    let (place, agent, version) = (place.clone(), agent.clone(), version.clone());
                    asking.set(false);
                    busy.set(Busy::Restoring);
                    dioxus::core::spawn_forever(async move { actions::restore(editor, place, agent, version).await; busy.set(Busy::Idle); });
                },
            }
        }
    }
}

#[component]
fn Conflict(place: Place, busy: Signal<Busy>, reload: EventHandler<()>) -> Element {
    let editor = use_context::<Editor>();
    let mut session = editor.session;
    let dirty = session.read().is_dirty();
    let working = busy() != Busy::Idle;
    let agent = place.agent.clone().unwrap_or_default();
    rsx! {
        section { class: "cms-notice warn", role: "alert",
            strong { "This agent changed since you opened it" }
            p { if dirty { "Someone saved a newer version. Your edits are still here and have not been saved." } else { "Someone saved a newer version. Load it before you publish." } }
            div { class: "actions",
                Button { disabled: working, onclick: move |_| reload.call(()), if dirty { "Discard my edits and load latest" } else { "Load latest version" } }
                if dirty {
                    Button { disabled: working,
                        onclick: move |_| {
                            let (place, agent) = (place.clone(), agent.clone());
                            busy.set(Busy::Saving);
                            dioxus::core::spawn_forever(async move { actions::save(editor, place, agent, String::new(), true).await; busy.set(Busy::Idle); });
                        },
                        "Save my edits anyway"
                    }
                }
                Button { onclick: move |_| session.write().conflict = false, "Keep editing" }
            }
        }
    }
}
