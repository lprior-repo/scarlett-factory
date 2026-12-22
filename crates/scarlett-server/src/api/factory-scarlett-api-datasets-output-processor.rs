use super::super::structured::project_fields;
use scarlett_runtime::processors::cyber_refusal::{
    CONTINUE_REASON, OutputStepAction, process_output_step,
};
use scarlett_runtime::turn::{
    FactoryError,
    ports::{CredentialAuthority, CredentialStore, StoredCredential, Tenant},
    reply_credential::stamp_reply_credentials,
    request::RequestContext,
};
use serde_json::{Map, Value, json};

pub(in super::super) const TARGET_ID: &str = "code-agent-output-processor";

pub(super) fn supports_input(input: &Value) -> bool {
    let has_messages = input
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|messages| !messages.is_empty());
    let empty_system = input.get("systemMessages").is_none_or(|messages| {
        messages.is_null() || messages.as_array().is_some_and(Vec::is_empty)
    });
    input.get("phase").and_then(Value::as_str) == Some("outputStep")
        && !has_messages
        && empty_system
}

pub(in super::super) fn validate(input: &Value) -> Result<(), ProcessorError> {
    OutputStep::decode(input).map(|_| ())
}

pub(in super::super) fn execute(
    input: &Value,
    processor_data: &Map<String, Value>,
) -> Result<Value, ProcessorError> {
    let context = RequestContext::for_processor_data(processor_data);
    let step = OutputStep::decode(input)?.check_refusal()?;
    Ok(step.stamp_replies(&context)?.project())
}

#[cfg(test)]
pub(in super::super) struct ReplyContextObservation {
    pub data: Option<Map<String, Value>>,
    pub has_user: bool,
    pub has_controller: bool,
}

#[cfg(test)]
tokio::task_local! {
    pub(in super::super) static REPLY_CONTEXT: std::cell::RefCell<Option<ReplyContextObservation>>;
}

#[derive(Debug, thiserror::Error)]
pub(in super::super) enum ProcessorError {
    #[error("{0}")]
    Input(&'static str),
    #[error("Workflow tripwire: {0}")]
    Tripwire(&'static str),
    #[error("{0}")]
    Credential(#[from] FactoryError),
}

const PROJECTED_FIELDS: [&str; 10] = [
    "stepNumber",
    "runId",
    "messageId",
    "finishReason",
    "providerMetadata",
    "text",
    "retryCount",
    "steps",
    "toolCalls",
    "usage",
];

struct OutputStep<'a> {
    input: &'a Value,
    state: Option<&'a Value>,
    retry_count: u64,
    message_list: MessageList,
}

impl<'a> OutputStep<'a> {
    fn decode(input: &'a Value) -> Result<Self, ProcessorError> {
        if input.get("phase").and_then(Value::as_str) != Some("outputStep") {
            return Err(ProcessorError::Input(
                "Native output processor requires the outputStep phase",
            ));
        }
        if input
            .get("messageList")
            .is_some_and(|value| !value.is_null())
        {
            return Err(ProcessorError::Input(
                "checkedMessageList.makeMessageSourceChecker is not a function",
            ));
        }
        let Some(messages) = input.get("messages").and_then(Value::as_array) else {
            return Err(ProcessorError::Input(
                "Processor cyber-refusal-handler requires messageList or messages for processOutputStep phase",
            ));
        };
        if !messages.is_empty()
            || input.get("systemMessages").is_some_and(|value| {
                !value.is_null() && !value.as_array().is_some_and(Vec::is_empty)
            })
        {
            return Err(ProcessorError::Input(
                "Native output processor requires empty messages and systemMessages",
            ));
        }
        let state = input.get("state").filter(|value| !value.is_null());
        if state.is_some_and(|value| !value.is_object()) {
            return Err(ProcessorError::Input(
                "Native output processor requires an object state",
            ));
        }
        let retry_count = match input.get("retryCount").filter(|value| !value.is_null()) {
            Some(value) => value
                .as_f64()
                .filter(|n| *n >= 0.0 && n.fract() == 0.0)
                .map(|n| u64::from(n > 0.0))
                .ok_or(ProcessorError::Input(
                    "Native output processor requires a non-negative integer retryCount",
                ))?,
            None => 0,
        };
        Ok(Self {
            input,
            state,
            retry_count,
            message_list: MessageList::default(),
        })
    }

    fn check_refusal(self) -> Result<Self, ProcessorError> {
        match process_output_step(
            self.input.get("finishReason").and_then(Value::as_str),
            self.input.get("providerMetadata"),
            self.retry_count,
        ) {
            OutputStepAction::PassThrough => Ok(self),
            OutputStepAction::AbortAndRetry => Err(ProcessorError::Tripwire(CONTINUE_REASON)),
        }
    }

    fn stamp_replies(mut self, context: &RequestContext<'_>) -> Result<Self, ProcessorError> {
        #[cfg(test)]
        let _ = REPLY_CONTEXT.try_with(|observation| {
            *observation.borrow_mut() = Some(ReplyContextObservation {
                data: context.processor_data().cloned(),
                has_user: context.user.is_some(),
                has_controller: context.controller.is_some(),
            });
        });
        stamp_reply_credentials(
            &OfflineCredentials,
            context,
            &mut self.message_list.messages,
        )?;
        Ok(self)
    }

    fn project(self) -> Value {
        let mut fields: Map<String, Value> = project_fields(self.input, &PROJECTED_FIELDS);
        fields.extend([
            ("phase".to_owned(), json!("outputStep")),
            (
                "state".to_owned(),
                self.state.map_or_else(|| json!({}), Value::clone),
            ),
            ("messageList".to_owned(), self.message_list.snapshot()),
            (
                "messages".to_owned(),
                Value::Array(self.message_list.messages),
            ),
            (
                "systemMessages".to_owned(),
                Value::Array(self.message_list.system_messages),
            ),
        ]);
        Value::Object(fields)
    }
}

struct OfflineCredentials;

impl CredentialStore for OfflineCredentials {
    fn get(&self, _: &str) -> Result<Option<StoredCredential>, FactoryError> {
        Ok(None)
    }
}

impl CredentialAuthority for OfflineCredentials {
    type Store = Self;

    fn tenant(&self, _: &RequestContext<'_>) -> Result<Option<Tenant>, FactoryError> {
        Ok(None)
    }

    fn store(&self, _: &RequestContext<'_>) -> Result<Option<Self::Store>, FactoryError> {
        Ok(None)
    }
}

#[derive(Default)]
struct MessageList {
    messages: Vec<Value>,
    system_messages: Vec<Value>,
}

impl MessageList {
    fn snapshot(&self) -> Value {
        let versions = json!({"aiV4": {}, "aiV5": {}, "aiV6": {}});
        json!({
            "_agentNetworkAppend": false,
            "all": {"aiV4": {}, "aiV5": {}, "aiV6": {}, "aiV7": {}},
            "assetDownloads": {},
            "filterIncompleteToolCalls": true,
            "input": versions,
            "inputPersisted": versions,
            "isRecording": false,
            "liveArrivals": 0,
            "livePlacement": {},
            "memoryInfo": null,
            "messages": self.messages,
            "recordedEvents": [],
            "remembered": versions,
            "rememberedPersisted": versions,
            "response": versions,
            "responseMessageSplits": {},
            "responsePersisted": versions,
            "seenAsStored": {},
            "spanRecordings": {},
            "stateManager": {
                "memoryMessages": {},
                "memoryMessagesPersisted": {},
                "newResponseMessages": {},
                "newResponseMessagesPersisted": {},
                "newUserMessages": {},
                "newUserMessagesPersisted": {},
                "userContextMessages": {},
                "userContextMessagesPersisted": {}
            },
            "systemMessages": self.system_messages,
            "taggedSystemMessages": {},
            "unavailableAttachmentUpdates": {}
        })
    }
}
