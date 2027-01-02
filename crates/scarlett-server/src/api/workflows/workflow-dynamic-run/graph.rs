use super::Execution;
use chrono::Utc;
use scarlett_core::{
    contracts::workflow_recovery::{
        MAX_TIMER_DELAY_MS, timer_duration_from_ms, timer_duration_until,
    },
    workflows::{Evaluation, mapping},
};
use serde_json::{Map, Value, json};
use std::time::Duration;

async fn sleep_bounded(mut duration: Duration) {
    let chunk = Duration::from_millis(MAX_TIMER_DELAY_MS as u64);
    while !duration.is_zero() {
        let delay = duration.min(chunk);
        tokio::time::sleep(delay).await;
        duration -= delay;
    }
}

async fn wait(entry: &Value) -> Result<i64, String> {
    let started = Utc::now();
    let delay = match entry["type"].as_str() {
        Some("sleep") => {
            timer_duration_from_ms(entry["duration"].as_f64().ok_or("Invalid duration")?)
        }
        Some("sleepUntil") => {
            timer_duration_until(entry["date"].as_str().ok_or("Invalid date")?, started)
        }
        _ => return Err("Expected a timer".to_owned()),
    }
    .map_err(|cause| cause.to_string())?;
    sleep_bounded(delay).await;
    Ok(Utc::now().timestamp_millis())
}

impl Execution {
    async fn parallel_timers(
        &mut self,
        steps: &[Value],
        input: &Value,
        started: i64,
    ) -> Result<Value, String> {
        let size = serde_json::to_vec(input)
            .map_err(|cause| cause.to_string())?
            .len();
        if size.saturating_mul(steps.len()) > super::super::MAX_EXECUTION_BODY_BYTES {
            return Err("Parallel timer result exceeds the workflow payload limit".to_owned());
        }
        let ended = futures_util::future::try_join_all(steps.iter().map(wait)).await?;
        let mut outputs = Map::new();
        for (child, ended) in steps.iter().zip(ended) {
            let id = child["id"].as_str().ok_or("Missing timer ID")?;
            self.path.push(id.to_owned());
            self.record_output(id, started, ended, input, input);
            outputs.insert(id.to_owned(), input.clone());
        }
        Ok(Value::Object(outputs))
    }

    pub(super) async fn run_entry(&mut self, entry: &Value, input: Value) -> Result<Value, Value> {
        let id = entry["id"].as_str();
        if let Some(id) = id {
            self.path.push(id.to_owned());
        }
        let started = Utc::now().timestamp_millis();
        let result = match entry["type"].as_str() {
            Some("mapping") => mapping::evaluate(
                Evaluation {
                    init_data: &self.init_data,
                    state: &self.state,
                    request_context: &self.request_context,
                    step_results: &self.step_results,
                },
                entry,
                &input,
            ),
            Some("sleep" | "sleepUntil") => wait(entry).await.map(|_| input.clone()),
            Some("parallel") => match entry["steps"].as_array() {
                Some(steps) => self.parallel_timers(steps, &input, started).await,
                None => Err("Missing parallel timers".into()),
            },
            _ => Err("Unsupported workflow operation".into()),
        }
        .map_err(|message| json!({"message":message,"stepId":id}));
        if let Some(id) = id {
            match &result {
                Ok(output) => {
                    self.record_output(id, started, Utc::now().timestamp_millis(), &input, output)
                }
                Err(error) => self.record_failure(id, started, input, error.clone()),
            }
        }
        result
    }
}

#[cfg(test)]
mod timer_tests {
    use super::{MAX_TIMER_DELAY_MS, sleep_bounded};
    use std::time::Duration;

    #[tokio::test(start_paused = true)]
    async fn bounded_sleep_preserves_remainder_across_chunks() {
        let wait = Duration::from_millis(MAX_TIMER_DELAY_MS as u64 + 10);
        let started = tokio::time::Instant::now();
        sleep_bounded(wait).await;
        assert_eq!(started.elapsed(), wait);
    }
}
