use dioxus::prelude::*;

use super::wire::{Check, CheckFailure, ModelCheck, ReplyCheck, SaveError};

#[derive(Default)]
pub(super) struct Feedback {
    pub listing: Vec<String>,
    pub connection: Option<ConnectionNotice>,
    pub reply: Option<(String, ReplyCheck)>,
    pub error: Option<String>,
    pub outdated: bool,
}

#[derive(Clone, PartialEq)]
pub(super) enum ConnectionNotice {
    Checked {
        latency_ms: u64,
        outcome: Result<usize, CheckFailure>,
    },
    Refused {
        message: String,
        failure: CheckFailure,
    },
}

impl ConnectionNotice {
    pub(super) fn checked(result: ModelCheck) -> Self {
        Self::Checked {
            latency_ms: result.latency_ms,
            outcome: result.outcome.map(|models| models.len()),
        }
    }
}

impl Feedback {
    pub(super) fn invalidate(&mut self) {
        self.outdated |=
            self.connection.is_some() || !self.listing.is_empty() || self.reply.is_some();
        self.connection = None;
        self.listing.clear();
        self.reply = None;
        self.error = None;
    }

    pub(super) fn start_check(&mut self, model: bool) {
        self.error = None;
        self.outdated = false;
        self.connection = None;
        if model {
            self.reply = None;
        }
    }

    pub(super) fn checked(&mut self, check: Check, model: Option<String>) {
        let ModelCheck {
            latency_ms,
            outcome,
        } = check.models;
        let outcome = outcome.map(|models| {
            let count = models.len();
            self.listing = models;
            count
        });
        let passed = outcome.is_ok();
        self.connection = Some(ConnectionNotice::Checked {
            latency_ms,
            outcome,
        });
        if let Some(model) = model {
            self.reply = check.reply.map(|reply| (model, reply));
            if self.reply.is_none() && passed {
                self.error = Some("The endpoint did not answer the test message.".to_owned());
            }
        }
    }

    pub(super) fn refused(&mut self, error: SaveError) {
        match error {
            SaveError::Api(error) => self.error = Some(error.to_string()),
            SaveError::Refused { message, failure } => {
                self.outdated = false;
                self.connection = Some(ConnectionNotice::Refused { message, failure });
            }
        }
    }

    pub(super) fn can_save_untested(&self) -> bool {
        matches!(self.connection, Some(ConnectionNotice::Refused { .. }))
    }
}

#[component]
pub(super) fn ConnectionResult(notice: ConnectionNotice) -> Element {
    match notice {
        ConnectionNotice::Refused { message, failure } => rsx! {
            FailureResult { failure, note: Some(message) }
        },
        ConnectionNotice::Checked {
            latency_ms,
            outcome,
        } => match outcome {
            Ok(count) => {
                let units = if count == 1 { "model" } else { "models" };
                rsx! { p { role: "status", "{count} {units} found in {latency_ms} ms. No model was called by this check." } }
            }
            Err(failure) => rsx! { FailureResult { failure, note: None } },
        },
    }
}

#[component]
fn FailureResult(failure: CheckFailure, note: Option<String>) -> Element {
    rsx! {
        div { role: "alert", class: "error provider-diagnostic",
            p { "{failure.message}" }
            if let Some(note) = note { p { "{note}" } }
            if let Some(detail) = failure.detail { pre { "{detail}" } }
        }
    }
}

#[component]
pub(super) fn ReplyResult(model: String, result: ReplyCheck) -> Element {
    let latency = result.latency_ms;
    match result.outcome {
        Ok(reply) if reply.is_empty() => rsx! {
            p { role: "status", "{model} answered in {latency} ms with an empty reply." }
        },
        Ok(reply) => rsx! {
            div { role: "status", class: "provider-diagnostic",
                p { "{model} replied in {latency} ms." }
                pre { "{reply}" }
            }
        },
        Err(failure) => rsx! { FailureResult { failure, note: None } },
    }
}
