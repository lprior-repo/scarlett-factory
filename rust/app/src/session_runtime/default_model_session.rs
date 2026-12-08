//! A live session seen as `DefaultModelSession`: the state and model ports the default-model
//! hydrate and the model switch run against. `SessionState::values` hands out a borrow, so the
//! wrapper keeps a snapshot that every write updates alongside the live state.

use factory_turn::FactoryError;
use factory_turn::default_model::DefaultModelSession;
use factory_turn::ports::SessionState;
use mastra_pg::thread_messages::thread_has_user_message;
use serde_json::{Map, Value};
use sqlx::PgPool;

use super::live::LiveSession;

pub struct LiveDefaultModelSession<'a> {
    session: &'a LiveSession,
    thread_id: String,
    resource_id: String,
    first_user_message: bool,
    snapshot: Map<String, Value>,
    current_model: String,
}

impl<'a> LiveDefaultModelSession<'a> {
    /// Reads `session.thread.firstUserMessage` up front: the port's probe is synchronous.
    pub async fn open(session: &'a LiveSession, pool: &PgPool) -> Result<Self, FactoryError> {
        let thread_id = session.current_thread().unwrap_or_default();
        let first_user_message = !thread_id.is_empty()
            && thread_has_user_message(pool, &thread_id)
                .await
                .map_err(|e| FactoryError(e.to_string()))?;
        Ok(Self::new(session, thread_id, first_user_message))
    }

    fn new(session: &'a LiveSession, thread_id: String, first_user_message: bool) -> Self {
        Self {
            thread_id,
            resource_id: session.resource_id(),
            first_user_message,
            snapshot: session.state().get(),
            current_model: session.state().model().unwrap_or_default(),
            session,
        }
    }
}

impl SessionState for LiveDefaultModelSession<'_> {
    fn values(&self) -> &Map<String, Value> {
        &self.snapshot
    }

    fn set(&mut self, updates: Vec<(&'static str, Option<Value>)>) -> Result<(), FactoryError> {
        for (key, value) in updates {
            match value {
                Some(value) => {
                    self.session.state().set(key, value.clone());
                    self.snapshot.insert(key.to_owned(), value);
                }
                None => {
                    self.session.state().remove(key);
                    self.snapshot.remove(key);
                }
            }
        }
        Ok(())
    }
}

impl DefaultModelSession for LiveDefaultModelSession<'_> {
    fn session_id(&self) -> &str {
        self.session.id()
    }

    fn resource_id(&self) -> &str {
        &self.resource_id
    }

    fn thread_id(&self) -> &str {
        &self.thread_id
    }

    /// The live wrapper always has the thread store wired, so `firstUserMessage` exists.
    fn has_first_user_message(&self) -> bool {
        true
    }

    /// Answers only for the thread read in `open`; any other thread is a caller bug, not a
    /// silent `false`.
    fn first_user_message(&self, thread_id: &str) -> Result<bool, FactoryError> {
        if thread_id == self.thread_id {
            Ok(self.first_user_message)
        } else {
            Err(FactoryError(format!(
                "first user message was read for thread {}, not {thread_id}",
                self.thread_id
            )))
        }
    }

    fn current_model(&self) -> &str {
        &self.current_model
    }

    fn switch_model(&mut self, model_id: &str) -> Result<(), FactoryError> {
        self.session.state().switch_model(model_id);
        self.current_model = model_id.to_owned();
        Ok(())
    }

    fn set_default_model(&mut self, model_id: &str) {
        self.session.state().set_default_model(model_id);
    }

    fn set_subagent_model(&mut self, model_id: &str, agent_type: &str) -> Result<(), FactoryError> {
        self.session
            .state()
            .set_subagent_model(agent_type, model_id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use factory_turn::default_model::DefaultModelSession;
    use factory_turn::ports::SessionState;
    use serde_json::{Map, Value, json};

    use super::LiveDefaultModelSession;
    use crate::session_runtime::live::LiveSession;

    fn live(initial: Map<String, Value>) -> LiveSession {
        LiveSession::new(
            "s1".to_owned(),
            "owner".to_owned(),
            "r1".to_owned(),
            Some("t1".to_owned()),
            None,
            initial,
        )
    }

    fn wrap(session: &LiveSession, first_user_message: bool) -> LiveDefaultModelSession<'_> {
        LiveDefaultModelSession::new(session, "t1".to_owned(), first_user_message)
    }

    #[test]
    fn writes_update_the_snapshot_and_the_live_state() {
        let session = live(Map::from_iter([("keep".to_owned(), json!(1))]));
        let mut port = wrap(&session, false);
        port.set(vec![
            ("factoryModelScope", Some(json!("factory"))),
            ("keep", None),
        ])
        .unwrap();
        assert_eq!(
            port.values().get("factoryModelScope"),
            Some(&json!("factory"))
        );
        assert!(port.values().get("keep").is_none());
        assert_eq!(
            session.state().value("factoryModelScope"),
            Some(json!("factory"))
        );
        assert!(session.state().value("keep").is_none());
    }

    #[test]
    fn switched_model_is_visible_to_both_ports() {
        let session = live(Map::new());
        let mut port = wrap(&session, true);
        port.switch_model("openai/gpt-a").unwrap();
        port.set_default_model("openai/gpt-b");
        assert_eq!(port.current_model(), "openai/gpt-a");
        assert_eq!(session.state().model().as_deref(), Some("openai/gpt-a"));
        assert_eq!(
            session.state().default_model().as_deref(),
            Some("openai/gpt-b")
        );
    }

    #[test]
    fn first_user_message_is_the_prefetched_answer_for_its_thread() {
        let session = live(Map::new());
        let port = wrap(&session, true);
        assert_eq!(port.thread_id(), "t1");
        assert_eq!(port.first_user_message("t1"), Ok(true));
        assert!(port.first_user_message("t2").is_err());
    }
}
