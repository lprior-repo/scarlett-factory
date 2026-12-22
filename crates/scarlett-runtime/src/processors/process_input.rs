use serde_json::{Value, json};

use crate::processors::notice::TASK_NOTICE;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessInputError {
    NonEmptyMessages,
    NonEmptySystemMessages,
    MalformedInput(&'static str),
}

pub fn process_input(input: &Value) -> Result<Value, ProcessInputError> {
    let messages = input
        .get("messages")
        .and_then(Value::as_array)
        .ok_or(ProcessInputError::MalformedInput("messages"))?;
    if !messages.is_empty() {
        return Err(ProcessInputError::NonEmptyMessages);
    }
    let input_system = input
        .get("systemMessages")
        .and_then(Value::as_array)
        .ok_or(ProcessInputError::MalformedInput("systemMessages"))?;
    if !input_system.is_empty() {
        return Err(ProcessInputError::NonEmptySystemMessages);
    }
    let state = input.get("state").cloned().unwrap_or_else(|| json!({}));
    let system_messages = json!([{"role": "system", "content": TASK_NOTICE}]);
    Ok(json!({
        "phase": "input",
        "messageList": message_list_skeleton(&system_messages),
        "systemMessages": system_messages,
        "state": state,
        "messages": []
    }))
}

fn message_list_skeleton(system_messages: &Value) -> Value {
    json!({
        "messages": [],
        "systemMessages": system_messages,
        "taggedSystemMessages": {},
        "memoryInfo": null,
        "stateManager": {
            "memoryMessages": {},
            "newUserMessages": {},
            "newResponseMessages": {},
            "userContextMessages": {},
            "memoryMessagesPersisted": {},
            "newUserMessagesPersisted": {},
            "newResponseMessagesPersisted": {},
            "userContextMessagesPersisted": {}
        },
        "assetDownloads": {},
        "unavailableAttachmentUpdates": {},
        "_agentNetworkAppend": false,
        "filterIncompleteToolCalls": true,
        "responseMessageSplits": {},
        "isRecording": false,
        "spanRecordings": {},
        "recordedEvents": [],
        "all": {"aiV5": {}, "aiV6": {}, "aiV7": {}, "aiV4": {}},
        "remembered": {"aiV5": {}, "aiV6": {}, "aiV4": {}},
        "rememberedPersisted": {"aiV5": {}, "aiV6": {}, "aiV4": {}},
        "input": {"aiV5": {}, "aiV6": {}, "aiV4": {}},
        "inputPersisted": {"aiV5": {}, "aiV6": {}, "aiV4": {}},
        "response": {"aiV5": {}, "aiV6": {}, "aiV4": {}},
        "responsePersisted": {"aiV5": {}, "aiV6": {}, "aiV4": {}},
        "seenAsStored": {},
        "livePlacement": {},
        "liveArrivals": 0
    })
}
