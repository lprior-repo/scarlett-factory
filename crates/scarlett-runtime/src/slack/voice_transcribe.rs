use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::slack::voice_clips::{ClipFailure, ClipReport, Fix};

pub const VOICE_CLIP_TIMEOUT: Duration = Duration::from_secs(60);

pub const MAX_CLIP_BYTES: usize = 8_388_608;

const MAX_ACTIVE_TRANSCRIPTIONS: usize = 4;
const DEFAULT_MIME_TYPE: &str = "audio/mp4";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sender {
    pub user_id: String,
    pub org_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactoryRef {
    pub id: String,
    pub model_scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupFailed;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    pub kind: String,
    pub fragment: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice<S> {
    Selected(S),
    Unavailable(String),
}

#[derive(Default)]
struct CancellationState {
    cancelled: AtomicBool,
    wake: Mutex<()>,
    changed: Condvar,
}

#[derive(Clone, Default)]
pub struct CancellationToken {
    state: Arc<CancellationState>,
}

impl CancellationToken {
    pub fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::Acquire)
    }

    pub fn wait_cancelled(&self, timeout: Duration) -> bool {
        let wake = self
            .state
            .wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.is_cancelled() {
            return true;
        }
        let result = self
            .state
            .changed
            .wait_timeout_while(wake, timeout, |_| !self.is_cancelled())
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.is_cancelled() || !result.1.timed_out()
    }

    fn cancel(&self) {
        let _wake = self
            .state
            .wake
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.state.cancelled.store(true, Ordering::Release);
        self.state.changed.notify_all();
    }
}

pub trait SpeechToText: Send + Sync + 'static {
    type Selection: Clone + Send + Sync + 'static;

    fn choose(
        &self,
        sender: &Sender,
        factory: Option<&FactoryRef>,
    ) -> Result<Choice<Self::Selection>, LookupFailed>;

    fn transcribe(
        &self,
        selection: &Self::Selection,
        audio: &[u8],
        mime_type: &str,
    ) -> Result<Option<String>, ProviderError>;

    fn transcribe_cancellable(
        &self,
        selection: &Self::Selection,
        audio: &[u8],
        mime_type: &str,
        cancellation: &CancellationToken,
    ) -> Result<Option<String>, ProviderError> {
        if cancellation.is_cancelled() {
            return Ok(None);
        }
        self.transcribe(selection, audio, mime_type)
    }
}

pub trait FactoryLookup {
    fn run(&self) -> Result<Option<FactoryRef>, LookupFailed>;
    fn home(&self) -> Option<FactoryRef>;
}

pub type Fetch = Arc<dyn Fn() -> Option<Vec<u8>> + Send + Sync>;

struct WorkerPool {
    active: Mutex<usize>,
    idle: Condvar,
}

static WORKER_POOL: LazyLock<WorkerPool> = LazyLock::new(|| WorkerPool {
    active: Mutex::new(0),
    idle: Condvar::new(),
});

#[cfg(test)]
static TEST_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

struct WorkerPermit;

impl WorkerPermit {
    fn acquire() -> Option<Self> {
        let mut active = WORKER_POOL
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *active >= MAX_ACTIVE_TRANSCRIPTIONS {
            return None;
        }
        *active += 1;
        Some(Self)
    }
}

impl Drop for WorkerPermit {
    fn drop(&mut self) {
        let pool = &*WORKER_POOL;
        let mut active = pool
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(remaining) = active.checked_sub(1) {
            *active = remaining;
            pool.idle.notify_all();
        }
    }
}

#[derive(Clone)]
pub struct Attachment {
    pub kind: String,
    pub name: Option<String>,
    pub url: Option<String>,
    pub size: Option<u64>,
    pub mime_type: Option<String>,
    pub fetch: Option<Fetch>,
}

#[derive(Clone)]
pub struct Message {
    pub id: String,
    pub raw: Value,
    pub text: String,
    pub paragraphs: Vec<String>,
    pub attachments: Vec<Attachment>,
}

fn download_failed() -> ClipFailure {
    ClipFailure {
        reason: "The clip could not be downloaded.".to_owned(),
        fix: Fix::Retry,
    }
}

fn too_long() -> ClipFailure {
    ClipFailure {
        reason: "The clip is too long.".to_owned(),
        fix: Fix::Shorter,
    }
}

fn timed_out() -> ClipFailure {
    ClipFailure {
        reason: format!(
            "Transcription timed out after {} seconds.",
            VOICE_CLIP_TIMEOUT.as_secs()
        ),
        fix: Fix::Retry,
    }
}

fn busy() -> ClipFailure {
    ClipFailure {
        reason: "Speech-to-text is busy. Try again shortly.".to_owned(),
        fix: Fix::Retry,
    }
}

fn recorded_clip_urls(raw: &Value) -> Vec<&str> {
    let Some(files) = raw.get("files").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut urls = Vec::new();
    for file in files {
        let Some(object) = file.as_object() else {
            return Vec::new();
        };
        let string_field = |key: &str| match object.get(key) {
            None => Some(None),
            Some(Value::String(text)) => Some(Some(text.as_str())),
            Some(_) => None,
        };
        let (Some(subtype), Some(url)) = (string_field("subtype"), string_field("url_private"))
        else {
            return Vec::new();
        };
        if let (Some("slack_audio"), Some(url)) = (subtype, url)
            && !url.is_empty()
        {
            urls.push(url);
        }
    }
    urls
}

fn voice_clip_indices(message: &Message) -> Vec<usize> {
    let recorded = recorded_clip_urls(&message.raw);
    message
        .attachments
        .iter()
        .enumerate()
        .filter(|(_, attachment)| {
            let recorded_url = attachment
                .url
                .as_deref()
                .is_some_and(|url| recorded.contains(&url));
            let named_audio = (attachment.kind == "audio" || attachment.kind == "video")
                && attachment
                    .name
                    .as_deref()
                    .is_some_and(|name| name.starts_with("audio_message"));
            recorded_url || named_audio
        })
        .map(|(index, _)| index)
        .collect()
}

fn say(message: &mut Message, text: &str) {
    message.text = if message.text.is_empty() {
        text.to_owned()
    } else {
        format!("{}\n\n{text}", message.text)
    };
    message.paragraphs.push(text.to_owned());
}

fn detach(message: &mut Message, indices: &[usize]) {
    let mut index = 0;
    message.attachments.retain(|_| {
        let keep = !indices.contains(&index);
        index += 1;
        keep
    });
}

fn sentence(fragment: &str) -> String {
    let mut chars = fragment.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => ".".to_owned(),
    }
}

fn provider_failure(error: &ProviderError) -> ClipFailure {
    let fix = match error.kind.as_str() {
        "auth" | "quota" | "model_rejected" => Fix::Settings,
        _ => Fix::Retry,
    };
    ClipFailure {
        reason: sentence(&error.fragment),
        fix,
    }
}

enum ClipResult {
    Transcript(String),
    Failed(ClipFailure),
}

fn transcribe_clip<S: SpeechToText>(
    adapter: &S,
    selection: &S::Selection,
    fetch: &Fetch,
    mime_type: &str,
    cancellation: &CancellationToken,
) -> Result<ClipResult, ProviderError> {
    if cancellation.is_cancelled() {
        return Ok(ClipResult::Failed(timed_out()));
    }
    let Some(audio) = fetch() else {
        return Ok(ClipResult::Failed(download_failed()));
    };
    if audio.len() > MAX_CLIP_BYTES {
        return Ok(ClipResult::Failed(too_long()));
    }
    if cancellation.is_cancelled() {
        return Ok(ClipResult::Failed(timed_out()));
    }
    match adapter.transcribe_cancellable(selection, &audio, mime_type, cancellation)? {
        Some(transcript) if !transcript.is_empty() && !cancellation.is_cancelled() => {
            Ok(ClipResult::Transcript(transcript))
        }
        _ => Ok(ClipResult::Failed(ClipFailure {
            reason: "No speech was detected in the clip.".to_owned(),
            fix: Fix::Rerecord,
        })),
    }
}

fn transcribe_attachment<S: SpeechToText>(
    adapter: &Arc<S>,
    selection: &S::Selection,
    attachment: &Attachment,
    timeout: Duration,
) -> ClipResult {
    let Some(fetch) = attachment.fetch.clone() else {
        return ClipResult::Failed(download_failed());
    };
    if attachment
        .size
        .is_some_and(|size| size > MAX_CLIP_BYTES as u64)
    {
        return ClipResult::Failed(too_long());
    }
    let mime_type = attachment
        .mime_type
        .clone()
        .unwrap_or_else(|| DEFAULT_MIME_TYPE.to_owned());
    let Some(permit) = WorkerPermit::acquire() else {
        return ClipResult::Failed(busy());
    };
    let (sender, receiver) = mpsc::channel();
    let adapter = Arc::clone(adapter);
    let selection = selection.clone();
    let cancellation = CancellationToken::default();
    let worker_cancellation = cancellation.clone();
    let spawned = thread::Builder::new().spawn(move || {
        let _permit = permit;
        let result = transcribe_clip(
            adapter.as_ref(),
            &selection,
            &fetch,
            &mime_type,
            &worker_cancellation,
        );
        let _ = sender.send(result);
    });
    if spawned.is_err() {
        return ClipResult::Failed(provider_failure(&unclassified_error()));
    }
    match receiver.recv_timeout(timeout) {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => ClipResult::Failed(provider_failure(&error)),
        Err(RecvTimeoutError::Timeout) => {
            cancellation.cancel();
            ClipResult::Failed(timed_out())
        }
        Err(RecvTimeoutError::Disconnected) => {
            cancellation.cancel();
            ClipResult::Failed(provider_failure(&unclassified_error()))
        }
    }
}

fn unclassified_error() -> ProviderError {
    ProviderError {
        kind: "unknown".to_owned(),
        fragment: "the speech-to-text provider returned an error".to_owned(),
    }
}

fn resolve_settings_factory(
    run: Option<&FactoryRef>,
    home: impl FnOnce() -> Option<FactoryRef>,
) -> Option<String> {
    if let Some(run) = run {
        return Some(run.id.clone());
    }
    home()
        .filter(|factory| factory.model_scope.as_deref() != Some("factory"))
        .map(|factory| factory.id)
}

fn transcribe_all<S: SpeechToText>(
    clips: &[(usize, usize)],
    messages: &mut [Message],
    sender: &Sender,
    adapter: &Arc<S>,
    run: Option<&FactoryRef>,
    timeout: Duration,
) -> Vec<ClipFailure> {
    let fail_every = |failure: ClipFailure| vec![failure; clips.len()];
    let selection = match adapter.choose(sender, run) {
        Err(LookupFailed) => {
            return fail_every(ClipFailure {
                reason: "Speech-to-text settings could not be loaded.".to_owned(),
                fix: Fix::Retry,
            });
        }
        Ok(Choice::Unavailable(reason)) => {
            return fail_every(ClipFailure {
                reason,
                fix: Fix::Settings,
            });
        }
        Ok(Choice::Selected(selection)) => selection,
    };
    let mut failures = Vec::new();
    for &(message_index, attachment_index) in clips {
        let attachment = &messages[message_index].attachments[attachment_index];
        match transcribe_attachment(adapter, &selection, attachment, timeout) {
            ClipResult::Transcript(transcript) => say(&mut messages[message_index], &transcript),
            ClipResult::Failed(failure) => failures.push(failure),
        }
    }
    failures
}

pub fn transcribe_voice_clips<S: SpeechToText, F: FactoryLookup>(
    messages: &mut [Message],
    sender: Option<&Sender>,
    adapter: Option<&Arc<S>>,
    factories: &F,
) -> Result<ClipReport, LookupFailed> {
    transcribe_voice_clips_within(messages, sender, adapter, factories, VOICE_CLIP_TIMEOUT)
}

pub fn transcribe_voice_clips_within<S: SpeechToText, F: FactoryLookup>(
    messages: &mut [Message],
    sender: Option<&Sender>,
    adapter: Option<&Arc<S>>,
    factories: &F,
    timeout: Duration,
) -> Result<ClipReport, LookupFailed> {
    let clip_indices: Vec<Vec<usize>> = messages.iter().map(voice_clip_indices).collect();
    let clips: Vec<(usize, usize)> = clip_indices
        .iter()
        .enumerate()
        .flat_map(|(message, indices)| indices.iter().map(move |&attachment| (message, attachment)))
        .collect();
    if clips.is_empty() {
        return Ok(ClipReport {
            transcribed: 0,
            failures: Vec::new(),
            settings_factory_id: None,
        });
    }
    let (Some(sender), Some(adapter)) = (sender, adapter) else {
        detach_all(messages, &clip_indices);
        let failure = ClipFailure {
            reason: "Voice clips need a linked Scarlett account with a speech-to-text API key."
                .to_owned(),
            fix: Fix::None,
        };
        return Ok(ClipReport {
            transcribed: 0,
            failures: vec![failure; clips.len()],
            settings_factory_id: None,
        });
    };
    let run = factories.run()?;
    let failures = transcribe_all(&clips, messages, sender, adapter, run.as_ref(), timeout);
    detach_all(messages, &clip_indices);
    let transcribed = clips.len() - failures.len();
    let needs_settings = failures.iter().any(|failure| failure.fix == Fix::Settings);
    let settings_factory_id = if needs_settings {
        resolve_settings_factory(run.as_ref(), || factories.home())
    } else {
        None
    };
    Ok(ClipReport {
        transcribed,
        failures,
        settings_factory_id,
    })
}

fn detach_all(messages: &mut [Message], clip_indices: &[Vec<usize>]) {
    for (message, indices) in messages.iter_mut().zip(clip_indices) {
        detach(message, indices);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_until_idle(timeout: Duration) -> bool {
        let pool = &*WORKER_POOL;
        let active = pool
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = pool
            .idle
            .wait_timeout_while(active, timeout, |active| *active > 0)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *result.0 == 0
    }

    fn attachment(fetch: Fetch) -> Attachment {
        Attachment {
            kind: "audio".to_owned(),
            name: None,
            url: None,
            size: None,
            mime_type: None,
            fetch: Some(fetch),
        }
    }

    struct Adapter {
        calls: Arc<Mutex<usize>>,
    }

    impl SpeechToText for Adapter {
        type Selection = ();

        fn choose(
            &self,
            _sender: &Sender,
            _factory: Option<&FactoryRef>,
        ) -> Result<Choice<Self::Selection>, LookupFailed> {
            Ok(Choice::Selected(()))
        }

        fn transcribe(
            &self,
            _selection: &Self::Selection,
            _audio: &[u8],
            _mime_type: &str,
        ) -> Result<Option<String>, ProviderError> {
            let mut calls = self
                .calls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *calls += 1;
            Ok(Some("hello".to_owned()))
        }
    }

    fn count_calls(calls: &Mutex<usize>) -> usize {
        *calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    #[test]
    fn timed_out_fetch_is_cancelled_and_active_workers_are_bounded() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(wait_until_idle(Duration::from_secs(1)));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let calls = Arc::new(Mutex::new(0));
        let adapter = Arc::new(Adapter {
            calls: Arc::clone(&calls),
        });
        let mut outcomes = Vec::new();
        for _ in 0..MAX_ACTIVE_TRANSCRIPTIONS {
            let gate = Arc::clone(&gate);
            let fetch: Fetch = Arc::new(move || {
                let (open, ready) = gate.as_ref();
                let open = open
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let _outcome =
                    ready.wait_timeout_while(open, Duration::from_secs(5), |open| !*open);
                Some(vec![0; 1])
            });
            outcomes.push(transcribe_attachment(
                &adapter,
                &(),
                &attachment(fetch),
                Duration::from_millis(10),
            ));
        }
        let rejected = transcribe_attachment(
            &adapter,
            &(),
            &attachment(Arc::new(|| Some(vec![0; 1]))),
            Duration::from_secs(1),
        );
        let (open, ready) = gate.as_ref();
        *open
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        ready.notify_all();
        assert!(wait_until_idle(Duration::from_secs(1)));
        assert!(outcomes
            .iter()
            .all(|outcome| matches!(outcome, ClipResult::Failed(failure) if failure.reason.starts_with("Transcription timed out after "))));
        assert!(matches!(
            rejected,
            ClipResult::Failed(ClipFailure { reason, fix: Fix::Retry })
                if reason == "Speech-to-text is busy. Try again shortly."
        ));
        assert_eq!(count_calls(&calls), 0);

        let completed = transcribe_attachment(
            &adapter,
            &(),
            &attachment(Arc::new(|| Some(vec![0; 1]))),
            Duration::from_secs(1),
        );
        assert!(matches!(completed, ClipResult::Transcript(text) if text == "hello"));
        assert_eq!(count_calls(&calls), 1);
    }

    struct CooperativeAdapter {
        cancellation_seen: Arc<AtomicBool>,
    }

    impl SpeechToText for CooperativeAdapter {
        type Selection = ();

        fn choose(
            &self,
            _sender: &Sender,
            _factory: Option<&FactoryRef>,
        ) -> Result<Choice<Self::Selection>, LookupFailed> {
            Ok(Choice::Selected(()))
        }

        fn transcribe(
            &self,
            _selection: &Self::Selection,
            _audio: &[u8],
            _mime_type: &str,
        ) -> Result<Option<String>, ProviderError> {
            Ok(None)
        }

        fn transcribe_cancellable(
            &self,
            _selection: &Self::Selection,
            _audio: &[u8],
            _mime_type: &str,
            cancellation: &CancellationToken,
        ) -> Result<Option<String>, ProviderError> {
            self.cancellation_seen.store(
                cancellation.wait_cancelled(Duration::from_secs(1)),
                Ordering::Release,
            );
            Ok(None)
        }
    }

    #[test]
    fn timed_out_provider_receives_cooperative_cancellation() {
        let _guard = TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(wait_until_idle(Duration::from_secs(1)));
        let cancellation_seen = Arc::new(AtomicBool::new(false));
        let adapter = Arc::new(CooperativeAdapter {
            cancellation_seen: Arc::clone(&cancellation_seen),
        });
        let result = transcribe_attachment(
            &adapter,
            &(),
            &attachment(Arc::new(|| Some(vec![0; 1]))),
            Duration::from_millis(250),
        );
        assert!(matches!(
            result,
            ClipResult::Failed(ClipFailure {
                fix: Fix::Retry,
                ..
            })
        ));
        assert!(wait_until_idle(Duration::from_secs(1)));
        assert!(cancellation_seen.load(Ordering::Acquire));
    }
}
