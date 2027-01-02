use dioxus::prelude::*;
use scarlett_core::clarity::{self as domain, Choice, Command, Draft, Effect, Inquiry, QUESTIONS, Resolution, Session, Topic};
use scarlett_core::contracts::open_decisions::DecisionKind;
use crate::{api, routes::board_route};

#[derive(Clone, Copy, PartialEq)]
struct Panel {
    project: Signal<String>,
    view: Signal<Option<domain::Conversation>>,
    current: Signal<Option<Session>>,
    busy: Signal<bool>,
    error: Signal<String>,
}

impl Panel {
    fn request(mut self, command: Option<Command>, selected: Option<String>) {
        if *self.busy.peek() { return; }
        self.busy.set(true);
        self.error.set(String::new());
        let project = self.project.peek().clone();
        let mut url = format!("{}/interviews", api::project_path(&project));
        if let Some(id) = &selected { url.push_str(&format!("?interview={}", api::encode(id))); }
        spawn(async move {
            let result = match &command {
                Some(input) => api::post_project::<domain::Conversation>(&url, &project, input).await,
                None => api::get_project(&url, &project).await,
            };
            match result {
                Ok(view) => {
                    if let Some(id) = selected {
                        if let Some(session) = view.sessions.iter().find(|s| s.id == id) {
                            self.current.set(Some(session.clone()));
                        } else { self.error.set("Interview not found in this project.".into()); }
                    }
                    self.view.set(Some(view));
                }
                Err(e) => self.error.set(e.to_string()),
            }
            self.busy.set(false);
        });
    }

    fn send(self, command: Command) {
        let selected = self.current.peek().as_ref().map(|s| s.id.clone());
        self.request(Some(command), selected);
    }

    fn start(mut self) {
        match api::automation_request_id() {
            Ok(id) => self.current.set(Some(Session {
                id, revision:0, draft:Draft { tasks:vec![domain::Task::default()], ..Draft::default() },
                readback:None, links:Vec::new(), decisions:Vec::new(),
            })),
            Err(e) => self.error.set(e.to_string()),
        }
    }
}

fn prompt(topic: Inquiry) -> &'static str {
    match topic {
        Inquiry::Changes => "What changed?",
        Inquiry::Blocked => "What is blocked?",
        Inquiry::Needed => "What needs my decision?",
    }
}

#[component]
pub(super) fn Conversation(project: String) -> Element {
    let panel = Panel {
        project: use_signal(|| project), view: use_signal(|| None), current: use_signal(|| None),
        busy: use_signal(|| false), error: use_signal(String::new),
    };
    use_effect(move || panel.request(None, None));
    let mut lookup = use_signal(String::new);
    let view = panel.view.read();
    let current = panel.current.read();
    rsx! {
        section { class: "operations-goals", aria_label: "Clarity",
            h2 { "Clarity" }
            if !panel.error.read().is_empty() {
                p { role: "alert", {panel.error.read().clone()} }
                button { r#type:"button", onclick:move |_| {
                    let id = panel.current.peek().as_ref().filter(|s| s.revision > 0).map(|s| s.id.clone());
                    panel.request(None,id);
                }, "Reload saved version" }
            }
            if (panel.busy)() { p { role:"status", "Contacting Clarity…" } }
            if let Some(view) = &*view {
                fieldset { disabled: (panel.busy)(),
                    legend { "Across factories you own" }
                    for topic in [Inquiry::Changes, Inquiry::Blocked, Inquiry::Needed] {
                        button { r#type:"button", onclick:move |_| panel.request(Some(Command::Ask { topic }),None), {prompt(topic)} }
                    }
                    for message in &view.messages {
                        details { key:"{message.id}", open: view.messages.first() == Some(message),
                            summary { {prompt(message.topic)} " · {message.at}" }
                            if message.links.is_empty() { p { "No matching work in your accessible projects." } }
                            for item in &message.links {
                                p { key:"{item.project}:{item.card}",
                                    Link { to:board_route(&item.project,"work",Some(item.card.clone())), "{item.title}" }
                                    " · {item.status} · {item.project}"
                                }
                            }
                        }
                    }
                }
                fieldset { disabled: (panel.busy)(),
                    legend { "Project interviews" }
                    button { r#type:"button", onclick:move |_| panel.start(), "New interview" }
                    for session in &view.sessions {
                        {
                            let id = session.id.clone();
                            let title = session.draft.answers.get(&Topic::Goal).map_or("Untitled",String::as_str);
                            let stage = if !session.links.is_empty() { "Approved" } else if session.readback.is_some() { "Readback" } else { "Draft" };
                            rsx! { button { key:"{id}", r#type:"button", onclick:move |_| panel.request(None,Some(id.clone())),
                                "{stage} · {title}" } }
                        }
                    }
                    label { "Resume by interview ID" input { value:"{lookup}", oninput:move |e| lookup.set(e.value()) } }
                    button { r#type:"button", disabled:lookup.read().trim().is_empty(), onclick:move |_| panel.request(None,Some(lookup().trim().into())), "Resume" }
                }
                if let Some(session) = &*current {
                    fieldset { disabled: (panel.busy)(),
                        legend { "Interview {session.id} · revision {session.revision}" }
                        Interview { key:"{session.id}:{session.revision}", session:session.clone(), panel }
                    }
                }
            }
        }
    }
}

#[component]
fn Interview(session: Session, panel: Panel) -> Element {
    let mut editing = use_signal(|| session.readback.is_none());
    let revision = session.revision;
    let id = session.id.clone();
    if editing() {
        return rsx! { Editor { session, panel } };
    }
    let Some(spec) = &session.readback else { return rsx! {} };
    let approved = !session.links.is_empty();
    let project = (panel.project)();
    rsx! {
        h3 { if approved { "Approved specification · version {spec.contract.version}" } else { "Readback · not yet approved" } }
        p { "Only these requirements, checks, choices and their answers go to workers. Private notes stay in your interview." }
        ol { for clause in &spec.contract.clauses { li { key:"{clause.number}", "{clause.requirement}" } } }
        if spec.unattended { p { "Start planning automatically as each hold clears. Project policy and approval gates still apply." } }
        else { p { "File in intake for manual start." } }
        for bead in &spec.work {
            article { key:"{bead.clause}",
                h4 { "Clause {bead.clause} · required passing test" }
                code { "cargo test -p {bead.check.package} {bead.check.target} -- --exact" }
                if let Some(delta) = bead.expected_delta { p { "Goal {bead.objective} / {bead.key_result} · movement {delta}" } }
                if !bead.depends_on.is_empty() { p { "Wait for merged clauses: {bead.depends_on:?}" } }
                if !approved {
                    if let Some(choice) = &bead.choice {
                        p { "{choice.kind:?} · {choice.effect:?} · {choice.question} Proposed default: {choice.default}" }
                        if choice.effect == Effect::Routine { p { "Record the default automatically." } }
                        else { p { "Hold this item for your answer." } }
                    }
                }
                if let Some(link) = session.links.iter().find(|l| l.clause == bead.clause) {
                    Link { to:board_route(&project,"work",Some(link.card.clone())), "Work item {link.work_item}" }
                    if link.merged { strong { " · Merged" } }
                    if link.waiting { strong { " · Waiting on a decision or dependency" } }
                    for decision in session.decisions.iter().filter(|d| d.clause == bead.clause) {
                        Answer { key:"{decision.id}", decision:decision.clone(), id:session.id.clone(), revision, panel }
                    }
                    Discover { id:session.id.clone(), revision, clause:bead.clause, panel }
                }
            }
        }
        if !approved {
            button { r#type:"button", onclick:move |_| editing.set(true), "Correct answers" }
            button { r#type:"button", onclick:move |_| panel.send(Command::Approve { id:id.clone(),revision }), "Approve specification and create work" }
        } else {
            button { r#type:"button", onclick:move |_| panel.request(None,Some(session.id.clone())), "Refresh work status" }
        }
    }
}

#[component]
fn Answer(decision: domain::Decision, id:String, revision:i32, panel:Panel) -> Element {
    let mut text = use_signal(String::new);
    let decision_id = decision.id.clone();
    rsx! {
        if decision.escape { strong { "Decision escape · discovered after merge" } }
        p { "{decision.choice.kind:?} · {decision.choice.effect:?} · {decision.choice.question}" }
        match &decision.resolution {
            Resolution::NeedsOwner => rsx! {
                p { "Needs owner · proposed default: {decision.choice.default}" }
                label { "Your binding answer" textarea { value:"{text}", maxlength:"1000", oninput:move |e| text.set(e.value()) } }
                button { r#type:"button", disabled:text.read().trim().is_empty(), onclick:move |_| {
                    panel.send(Command::Answer { id:id.clone(),revision,decision:decision_id.clone(),answer:text() });
                }, "Add answer to specification" }
            },
            Resolution::Answered {number,answer} => rsx! { p { "Owner answer · clause {number}: {answer}" } },
            Resolution::Defaulted {number,answer} => rsx! { p { "Default · clause {number}: {answer}" } },
        }
    }
}

#[component]
fn Discover(id:String,revision:i32,clause:u32,panel:Panel) -> Element {
    let mut choice = use_signal(Choice::default);
    rsx! {
        details {
            summary { "Record a newly discovered decision" }
            ChoiceInput { value:choice(), changed:move |next| choice.set(next) }
            button { r#type:"button", onclick:move |_| panel.send(Command::Discover { id:id.clone(),revision,clause,choice:choice() }), "Record decision" }
        }
    }
}

#[component]
fn Editor(session:Session,panel:Panel) -> Element {
    let mut draft = use_signal(|| session.draft);
    let revision = session.revision;
    let save_id = session.id.clone();
    let review_id = session.id;
    let state = draft.read();
    rsx! {
        p { "Save a draft before leaving. Only explicit approval after readback creates work." }
        label { "Private notes · never sent to workers"
            textarea { value:"{state.private_notes}", maxlength:"8192", oninput:move |e| draft.write().private_notes=e.value() }
        }
        Voice { project:(panel.project)(), draft }
        h3 { "Approved answers will be shared with the linked work" }
        for (topic, label, question) in QUESTIONS {
            label { key:"{label}", "{question}"
                textarea { value:state.answers.get(&topic).map_or("",String::as_str), maxlength:"1024",
                    oninput:move |e| { draft.write().answers.insert(topic,e.value()); } }
            }
        }
        h3 { "Work and executable key results" }
        p { "Split the goal into independent pieces. Pick dependencies only when merging an earlier item is required." }
        for (index,task) in state.tasks.iter().enumerate() {
            TaskInput { key:"{index}", index, task:task.clone(), draft }
        }
        button { r#type:"button", disabled:state.tasks.len()>=domain::MAX_TASKS, onclick:move |_| {
            draft.write().tasks.push(domain::Task::default());
        }, "Add work item" }
        if state.tasks.len()>1 {
            button { r#type:"button", onclick:move |_| { draft.write().tasks.pop(); }, "Remove last work item" }
        }
        label { input { r#type:"checkbox", checked:state.unattended, onchange:move |e| draft.write().unattended=e.checked() }
            "Authorize unattended planning and routine delivery within project policy. Changes to intent, authority and budget need my decision." }
        button { r#type:"button", onclick:move |_| panel.send(Command::Save { id:save_id.clone(),revision,draft:draft() }), "Save draft" }
        button { r#type:"button", onclick:move |_| panel.send(Command::Review { id:review_id.clone(),revision,draft:draft() }), "Read back choices" }
    }
}

#[component]
fn TaskInput(index:usize,task:domain::Task,mut draft:Signal<Draft>) -> Element {
    let number = index + 1;
    let change = move |field:fn(&mut domain::Task)->&mut String| move |e:FormEvent| {
        if let Some(row) = draft.write().tasks.get_mut(index) { *field(row) = e.value(); }
    };
    rsx! {
        fieldset {
            legend { "Work clause {number}" }
            label { "Observable requirement" textarea { value:"{task.requirement}", maxlength:"1024", oninput:change(|t| &mut t.requirement) } }
            label { "Rust package" input { value:"{task.package}", oninput:change(|t| &mut t.package) } }
            label { "Exact test name including module path" input { value:"{task.test}", oninput:change(|t| &mut t.test) } }
            details { open:!task.objective.is_empty(),
                summary { "Link to an existing measurable goal (required when configured)" }
                label { "Objective ID" input { value:"{task.objective}", oninput:change(|t| &mut t.objective) } }
                label { "Key result ID" input { value:"{task.key_result}", oninput:change(|t| &mut t.key_result) } }
                label { "Expected numeric change" input { value:"{task.expected_delta}", oninput:change(|t| &mut t.expected_delta) } }
            }
            for parent in 1..number {
                if let Ok(parent) = u32::try_from(parent) {
                    label { key:"{parent}", input { r#type:"checkbox", checked:task.depends_on.contains(&parent), onchange:move |e| {
                        if let Some(row) = draft.write().tasks.get_mut(index) {
                            row.depends_on.retain(|v| *v != parent);
                            if e.checked() { row.depends_on.push(parent); }
                        }
                    } } "Wait for work clause {parent}" }
                }
            }
            label { input { r#type:"checkbox", checked:task.choice.is_some(), onchange:move |e| {
                if let Some(row) = draft.write().tasks.get_mut(index) { row.choice=e.checked().then(Choice::default); }
            } } "The specification leaves a decision open" }
            if let Some(choice) = &task.choice {
                ChoiceInput { value:choice.clone(), changed:move |next| {
                    if let Some(row) = draft.write().tasks.get_mut(index) { row.choice=Some(next); }
                } }
            }
        }
    }
}

#[component]
fn ChoiceInput(value:Choice,changed:EventHandler<Choice>) -> Element {
    let kinds = [DecisionKind::Assumption,DecisionKind::Unspecified,DecisionKind::Ambiguity,DecisionKind::EnvDependency,DecisionKind::Unverified,DecisionKind::Conflict];
    let effects = [(Effect::Behavior,"Observable behavior"),(Effect::Api,"Public API"),(Effect::Budget,"Budget"),
        (Effect::Irreversible,"Costly to reverse"),(Effect::Authority,"Authority"),(Effect::Intent,"Intent"),(Effect::Routine,"None · take the default")];
    let edit = move |next:Choice| changed.call(next);
    let kind_choice = value.clone();
    let effect_choice = value.clone();
    let question_choice = value.clone();
    let default_choice = value.clone();
    rsx! {
        label { "Kind" select { onchange:move |e| {
            if let Some(kind) = e.value().parse::<usize>().ok().and_then(|i| kinds.get(i)) {
                edit(Choice { kind:*kind,..kind_choice.clone() });
            }
        }, for (i,kind) in kinds.iter().enumerate() { option { value:"{i}", selected:*kind==value.kind, "{kind:?}" } } } }
        label { "What would this change?" select { onchange:move |e| {
            if let Some((effect,_)) = e.value().parse::<usize>().ok().and_then(|i| effects.get(i)) {
                edit(Choice { effect:*effect,..effect_choice.clone() });
            }
        }, for (i,(effect,label)) in effects.iter().enumerate() { option { value:"{i}", selected:*effect==value.effect, "{label}" } } } }
        label { "Question" input { value:"{value.question}", maxlength:"500", oninput:move |e| edit(Choice { question:e.value(),..question_choice.clone() }) } }
        label { "Proposed default" input { value:"{value.default}", maxlength:"500", oninput:move |e| edit(Choice { default:e.value(),..default_choice.clone() }) } }
    }
}

#[component]
fn Voice(project:String, mut draft:Signal<Draft>) -> Element {
    let mut busy = use_signal(|| false);
    let mut error = use_signal(String::new);
    let mut transcript = use_signal(String::new);
    let mut target = use_signal(|| Topic::Goal);
    rsx! {
        details {
            summary { "Answer by voice" }
            p { "The configured voice provider transcribes this recording. Correct the text before using it. Audio is not attached to work." }
            input { r#type:"file", accept:"audio/*", disabled:busy(), aria_label:"Choose audio to transcribe",
                onchange:move |event:FormEvent| {
                    let project = project.clone();
                    async move {
                        let Some(file) = event.files().into_iter().next() else { return };
                        error.set(String::new());
                        busy.set(true);
                        match transcribe(&project,file).await {
                            Ok(text) => transcript.set(text), Err(message) => error.set(message),
                        }
                        busy.set(false);
                    }
                }
            }
            if busy() { p { role:"status", "Transcribing…" } }
            if !error.read().is_empty() { p { role:"alert", "{error}" } }
            label { "Private transcription · edit before using" textarea { value:"{transcript}", oninput:move |e| transcript.set(e.value()) } }
            label { "Replace answer" select { onchange:move |e| {
                if let Some((topic,_,_)) = e.value().parse::<usize>().ok().and_then(|i| QUESTIONS.get(i)) { target.set(*topic); }
            }, for (i,(_,name,_)) in QUESTIONS.iter().enumerate() { option { value:"{i}", "{name}" } } } }
            button { r#type:"button", disabled:busy() || transcript.read().trim().is_empty(), onclick:move |_| {
                draft.write().answers.insert(target(),transcript());
                transcript.set(String::new());
            }, "Use corrected text in draft" }
        }
    }
}

async fn transcribe(project:&str,file:dioxus::html::FileData) -> Result<String,String> {
    #[derive(serde::Deserialize)]
    struct Transcript { text:String }
    if file.size()==0 || file.size()>8*1024*1024 { return Err("Choose a nonempty recording up to 8 MiB.".into()); }
    let mime = file.content_type().filter(|m| m.starts_with("audio/")).ok_or("Choose an audio recording.")?;
    let bytes = file.read_bytes().await.map_err(|_| "Could not read recording.")?;
    let url = format!("/web/voice/transcribe?factoryId={}",api::encode(project));
    let response = gloo_net::http::Request::post(&url).header("x-scarlett-project",project).header("content-type",&mime)
        .body(js_sys::Uint8Array::from(bytes.as_ref())).map_err(|e| e.to_string())?
        .send().await.map_err(|e| e.to_string())?;
    api::decode::<Transcript>(response).await.map(|reply| reply.text).map_err(|e| e.to_string())
}
