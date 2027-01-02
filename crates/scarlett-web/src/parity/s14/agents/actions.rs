use dioxus::prelude::*;

use super::{
    client::{self, Outcome, SaveRequest},
    routes::Place,
    section::Section,
    widgets::Editor,
};

const INCOMPLETE: &str = "Please fill in all required fields";

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Busy {
    Idle,
    Saving,
    Publishing,
    Restoring,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Action {
    Create,
    Save { overwrite: bool },
    Publish,
    Restore(String),
}

fn refuse_incomplete(editor: Editor, place: &Place) -> bool {
    let mut session = editor.session;
    let problem = session.write().first_problem();
    let Some((section, message)) = problem else {
        return false;
    };
    editor.fail(format!("{INCOMPLETE}: {message}"));
    navigator().push(place.at(section));
    true
}

fn is_current(editor: Editor, project: &str) -> bool {
    editor.session.peek().project == project
}

pub(super) async fn create(editor: Editor, place: Place) {
    let mut session = editor.session;
    if refuse_incomplete(editor, &place) {
        return;
    }
    let sent = session.peek().draft.clone();
    let mut stored = sent.clone();
    let result = client::create(&editor.net(), &mut stored).await;
    if !is_current(editor, &place.project) {
        return;
    }
    session.write().adopt_clients(&sent, &stored);
    match result {
        Ok(Outcome::Done(id)) => {
            editor.say("Agent created successfully");
            navigator().push(
                Place {
                    agent: Some(id),
                    section: Section::Information,
                    version: None,
                    ..place
                }
                .route(),
            );
        }
        Ok(Outcome::Refused(problem)) => editor.fail(problem),
        Ok(Outcome::Conflict) => editor.fail("An agent with this name already exists"),
        Err(failure) => editor.fail(format!("Failed to create agent: {failure}")),
    }
}

pub(super) async fn save(
    editor: Editor,
    place: Place,
    agent: String,
    message: String,
    overwrite: bool,
) -> bool {
    let mut session = editor.session;
    if refuse_incomplete(editor, &place) {
        return false;
    }
    let (sent, before, base) = {
        let state = session.peek();
        (state.draft.clone(), state.saved.clone(), state.base.clone())
    };
    let mut stored = sent.clone();
    let result = client::save(
        &editor.net(),
        &mut stored,
        SaveRequest {
            agent: &agent,
            before: &before,
            base: base.as_deref(),
            overwrite,
            message: &message,
        },
    )
    .await;
    if !is_current(editor, &place.project) {
        return false;
    }
    if !matches!(result, Ok(Outcome::Done(_))) {
        session.write().adopt_clients(&sent, &stored);
    }
    match result {
        Ok(Outcome::Done(versions)) => {
            session.write().after_save(&sent, stored, versions);
            editor.say("Draft saved");
            return true;
        }
        Ok(Outcome::Conflict) => session.write().conflict = true,
        Ok(Outcome::Refused(problem)) => editor.fail(problem),
        Err(failure) => {
            editor.fail(format!("Failed to save draft: {failure}"));
        }
    }
    false
}

pub(super) async fn publish(editor: Editor, place: Place, agent: String) {
    let mut session = editor.session;
    let net = editor.net();
    let (draft, base, viewed) = {
        let state = session.peek();
        (
            state.shown().clone(),
            state.base.clone(),
            state
                .viewing
                .as_ref()
                .map(|viewing| viewing.version.clone()),
        )
    };
    let result = match viewed {
        Some(version) => match client::prompt_problem(&net, &draft).await {
            Some(problem) => Ok(Outcome::Refused(problem)),
            None => client::activate(&net, &agent, &version)
                .await
                .map(|()| Outcome::Done(version)),
        },
        None => client::publish(&net, &agent, &draft, base.as_deref()).await,
    };
    if !is_current(editor, &place.project) {
        return;
    }
    match result {
        Ok(Outcome::Done(version)) => {
            session.write().active = Some(version);
            editor.say("Agent published");
        }
        Ok(Outcome::Conflict) => session.write().conflict = true,
        Ok(Outcome::Refused(problem)) => editor.fail(problem),
        Err(failure) => editor.fail(format!("Failed to publish agent: {failure}")),
    }
}

pub(super) async fn restore(editor: Editor, place: Place, agent: String, version: String) {
    let mut session = editor.session;
    let result = client::restore(&editor.net(), &agent, &version).await;
    if !is_current(editor, &place.project) {
        return;
    }
    match result {
        Ok(loaded) => {
            session.write().reload(loaded);
            navigator().replace(place.with_version(None));
            editor.say("Version restored as a new draft");
        }
        Err(failure) => editor.fail(format!("Failed to restore version: {failure}")),
    }
}
