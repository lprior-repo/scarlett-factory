use scarlett_runtime::stream::session_sse::{SseFrame, SseMessage, SseView};
use serde_json::{Value, json};
use sqlx::PgPool;

pub(in super::super) struct Snapshot {
    pub(in super::super) binding: Option<(String, String)>,
    full: SseMessage,
    usage: Option<SseMessage>,
}

impl Snapshot {
    pub(in super::super) fn token_usage(saved: Option<&Value>) -> Value {
        usage(saved)
    }

    pub(in super::super) fn full(&self) -> SseMessage {
        self.full.clone()
    }

    pub(in super::super) async fn load(
        pool: &PgPool,
        resource: &str,
        thread: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        let row = sqlx::query_as::<_, (Option<Value>,)>(
            r#"SELECT metadata FROM scarlett_threads WHERE id = $1 AND "resourceId" = $2"#,
        )
        .bind(thread)
        .bind(resource)
        .fetch_optional(pool)
        .await?;
        Ok(row.map(|(metadata,)| {
            let mut snapshot = Self::new(metadata.as_ref());
            snapshot.binding = Some((resource.to_owned(), thread.to_owned()));
            snapshot
        }))
    }

    pub(in super::super) fn new(metadata: Option<&Value>) -> Self {
        let saved_usage = metadata.and_then(|value| value.get("tokenUsage"));
        let usage = usage(saved_usage);
        let reconnect_usage = (usage["totalTokens"].as_f64().is_some_and(|v| v > 0.0))
            .then(|| wire(json!({"type":"usage_update","usage":empty_usage(),"total":usage})));
        let full = wire(json!({"type":"display_state_changed","displayState":{
            "isRunning":false,
            "currentMessage":null,
            "queuedFollowUps":0,
            "tokenUsage":usage.clone(),
            "activeTools":{},
            "toolInputBuffers":{},
            "pendingApprovals":{},
            "pendingSuspensions":{},
            "activeSubagents":{},
            "omProgress":{
                "status":"idle",
                "pendingTokens":0,
                "threshold":30_000,
                "thresholdPercent":0,
                "observationTokens":0,
                "reflectionThreshold":40_000,
                "reflectionThresholdPercent":0,
                "buffered":{
                    "observations":{"status":"idle","chunks":0,"messageTokens":0,
                        "projectedMessageRemoval":0,"observationTokens":0},
                    "reflection":{"status":"idle","inputObservationTokens":0,"observationTokens":0}
                },
                "generationCount":0,
                "stepNumber":0,
                "preReflectionTokens":0
            },
            "bufferingMessages":false,
            "bufferingObservations":false,
            "modifiedFiles":{},
            "tasks":[],
            "previousTasks":[]
        }}));
        Self {
            binding: None,
            full,
            usage: reconnect_usage,
        }
    }

    pub(super) fn bootstrap(&self, view: SseView) -> Vec<SseMessage> {
        match view {
            SseView::Full => vec![self.full.clone()],
            SseView::Lean => self.usage.iter().cloned().collect(),
        }
    }
}

fn wire(event: Value) -> SseMessage {
    SseMessage::raw(SseFrame::new(format!("data: {event}\n\n")))
}

fn empty_usage() -> Value {
    json!({"promptTokens":0,"completionTokens":0,"totalTokens":0,
        "cachedInputTokens":0,"cacheCreationInputTokens":0})
}

fn usage(saved: Option<&Value>) -> Value {
    let mut usage = empty_usage();
    if let (Some(usage), Some(saved)) = (usage.as_object_mut(), saved.and_then(Value::as_object)) {
        for (key, value) in saved {
            if !value.is_null() || !usage.contains_key(key) {
                usage.insert(key.clone(), value.clone());
            }
        }
    }
    usage
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_lean_reconnect_does_not_start_a_message() {
        assert!(Snapshot::new(None).bootstrap(SseView::Lean).is_empty());
        let saved = json!({"tokenUsage":{"totalTokens":13,"promptTokens":8,"completionTokens":5}});
        let snapshot = Snapshot::new(Some(&saved));
        assert_eq!(
            snapshot.bootstrap(SseView::Lean),
            [wire(json!({
                "type":"usage_update",
                "usage":empty_usage(),
                "total":{
                    "promptTokens":8,"completionTokens":5,"totalTokens":13,
                    "cachedInputTokens":0,"cacheCreationInputTokens":0
                }
            }))]
        );
    }
}
