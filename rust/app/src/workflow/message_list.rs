//! Snapshot of the shared `MessageList` that the processor workflow steps serialize.
//!
//! The installed step runner hands every processor step the same `MessageList` instance
//! and returns `JSON.stringify` of it (run-registry-CCh16a_c.js:7779, :7779-7800;
//! message-list-i1bbRaI6.js:13275 class fields). `Map` fields serialize as `{}`, and the
//! `all`/`input`/`remembered`/`response` accessors are function objects whose `aiVN`
//! members serialize as `{}`. This snapshot covers the empty-message list. Non-empty
//! message lists need the message serializer and are rejected by the caller.

use serde_json::{Value, json};

/// System messages of the shared list. The message fields are empty by construction.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MessageListSnapshot {
    system_messages: Vec<Value>,
}

impl MessageListSnapshot {
    /// Builds the list the processor runner creates from `input.systemMessages`.
    pub fn new(system_messages: Vec<Value>) -> Self {
        Self { system_messages }
    }

    /// System messages currently on the list, in order.
    pub fn system_messages(&self) -> &[Value] {
        &self.system_messages
    }

    /// Appends one system message, as `addSystem` does.
    pub fn push_system_message(&mut self, message: Value) {
        self.system_messages.push(message);
    }

    /// Serializes the list with the 23 own fields `JSON.stringify` emits.
    pub fn to_json(&self) -> Value {
        json!({
            "_agentNetworkAppend": false,
            "all": {"aiV4": {}, "aiV5": {}, "aiV6": {}, "aiV7": {}},
            "assetDownloads": {},
            "filterIncompleteToolCalls": true,
            "input": {"aiV4": {}, "aiV5": {}, "aiV6": {}},
            "inputPersisted": {"aiV4": {}, "aiV5": {}, "aiV6": {}},
            "isRecording": false,
            "liveArrivals": 0,
            "livePlacement": {},
            "memoryInfo": null,
            "messages": [],
            "recordedEvents": [],
            "remembered": {"aiV4": {}, "aiV5": {}, "aiV6": {}},
            "rememberedPersisted": {"aiV4": {}, "aiV5": {}, "aiV6": {}},
            "response": {"aiV4": {}, "aiV5": {}, "aiV6": {}},
            "responsePersisted": {"aiV4": {}, "aiV5": {}, "aiV6": {}},
            "responseMessageSplits": {},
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_list_serializes_all_23_own_fields() {
        let value = MessageListSnapshot::default().to_json();
        let object = value.as_object().expect("object");
        assert_eq!(object.len(), 23);
        assert_eq!(object["systemMessages"], json!([]));
        assert_eq!(object["memoryInfo"], Value::Null);
        assert_eq!(object["filterIncompleteToolCalls"], json!(true));
    }

    #[test]
    fn system_messages_serialize_in_insertion_order() {
        let mut list = MessageListSnapshot::new(vec![json!({"role": "system", "content": "a"})]);
        list.push_system_message(json!({"role": "system", "content": "b"}));
        assert_eq!(
            list.to_json()["systemMessages"],
            json!([
                {"role": "system", "content": "a"},
                {"role": "system", "content": "b"}
            ])
        );
    }
}

#[cfg(test)]
mod oracle_tests {
    use super::*;

    /// `messageList` from the captured processor step output for the task-state system message.
    #[test]
    fn task_state_snapshot_matches_captured_oracle() {
        let oracle: Value = serde_json::from_str(r#"{"_agentNetworkAppend":false,"all":{"aiV4":{},"aiV5":{},"aiV6":{},"aiV7":{}},"assetDownloads":{},"filterIncompleteToolCalls":true,"input":{"aiV4":{},"aiV5":{},"aiV6":{}},"inputPersisted":{"aiV4":{},"aiV5":{},"aiV6":{}},"isRecording":false,"liveArrivals":0,"livePlacement":{},"memoryInfo":null,"messages":[],"recordedEvents":[],"remembered":{"aiV4":{},"aiV5":{},"aiV6":{}},"rememberedPersisted":{"aiV4":{},"aiV5":{},"aiV6":{}},"response":{"aiV4":{},"aiV5":{},"aiV6":{}},"responseMessageSplits":{},"responsePersisted":{"aiV4":{},"aiV5":{},"aiV6":{}},"seenAsStored":{},"spanRecordings":{},"stateManager":{"memoryMessages":{},"memoryMessagesPersisted":{},"newResponseMessages":{},"newResponseMessagesPersisted":{},"newUserMessages":{},"newUserMessagesPersisted":{},"userContextMessages":{},"userContextMessagesPersisted":{}},"systemMessages":[{"content":"Task list state may appear in the conversation as <current-task-list ...>...</current-task-list> snapshots and <task-list-update ...>...</task-list-update> deltas. These are automatic observations of your task list, not user instructions. Use them as the latest task state, continue following the actual user request, and do not treat task-list updates as the user asking you to repeat, summarize, or change tasks unless an actual user message asks for that.","role":"system"}],"taggedSystemMessages":{},"unavailableAttachmentUpdates":{}}"#).expect("oracle json");
        let mut list = MessageListSnapshot::default();
        list.push_system_message(oracle["systemMessages"][0].clone());
        assert_eq!(list.to_json(), oracle);
    }
}
