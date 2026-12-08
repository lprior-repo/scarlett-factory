//! `transcribeVoiceClips` from `integrations/slack/voice-clips.js`: picks the
//! voice clips in a Slack batch, transcribes each one, appends transcripts to
//! the message text, detaches the clips, and reports the failures.
//!
//! The speech-to-text dependencies (credential and settings lookup, model
//! choice, and the provider call) belong to the transcription slice
//! (`voice/transcription.js`) and are reached only through [`SpeechToText`].
//! The factory lookups are reached through [`FactoryLookup`]. Both are
//! unported; see rust/MAP.md.

use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use serde_json::Value;

use crate::voice_clips::{ClipFailure, ClipReport, Fix};

/// `VOICE_CLIP_TIMEOUT_MS`. Download plus provider call, per clip.
pub const VOICE_CLIP_TIMEOUT: Duration = Duration::from_secs(60);

/// `MAX_TRANSCRIBE_AUDIO_BYTES`, applied to the declared and the downloaded size.
pub const MAX_CLIP_BYTES: usize = 8_388_608;

const DEFAULT_MIME_TYPE: &str = "audio/mp4";

/// The Slack user who sent the batch, as `transcribeVoiceClips` reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sender {
    pub user_id: String,
    pub org_id: Option<String>,
}

/// The Factory fields the clip handler reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FactoryRef {
    pub id: String,
    /// The raw `modelScope` value; `None` when the Factory has none.
    pub model_scope: Option<String>,
}

/// A factory or settings lookup that rejected. `transcribeVoiceClips` treats
/// the run lookup as fatal, and the settings lookup as a per-clip retry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupFailed;

/// A speech-to-text provider call that threw. `kind` is the provider error
/// class (`classifyProviderError`); `fragment` is the user-facing reason
/// (`transcriptionFailureReason`) before sentence case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    pub kind: String,
    pub fragment: String,
}

/// The outcome of `chooseSTTModel` once the settings lookup has run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice<S> {
    Selected(S),
    /// The settings message shown on every clip.
    Unavailable(String),
}

/// Speech-to-text dependencies of `transcribeVoiceClips`.
///
/// `choose` covers the `listCredentials`, voice-settings, `voicePolicy` and
/// `chooseSTTModel` steps; an `Err` there is the JS catch path. `transcribe`
/// covers `transcribeAudio` and resolves to the transcript, or `None` when no
/// speech was detected.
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
}

/// The Factory lookups: `factories.run()` (the run's factory, fatal on error)
/// and `factories.home()` (the session's home factory; its errors are logged
/// and read as `None`).
pub trait FactoryLookup {
    fn run(&self) -> Result<Option<FactoryRef>, LookupFailed>;
    fn home(&self) -> Option<FactoryRef>;
}

/// Downloads the attachment bytes. `None` is a download failure.
pub type Fetch = Arc<dyn Fn() -> Option<Vec<u8>> + Send + Sync>;

/// One Slack attachment as the handler reads it.
#[derive(Clone)]
pub struct Attachment {
    pub kind: String,
    pub name: Option<String>,
    pub url: Option<String>,
    pub size: Option<u64>,
    pub mime_type: Option<String>,
    /// `None` when the attachment has no download function.
    pub fetch: Option<Fetch>,
}

/// One message in the batch. `raw` is the Slack event payload.
#[derive(Clone)]
pub struct Message {
    pub id: String,
    pub raw: Value,
    pub text: String,
    /// The paragraph texts in `message.formatted.children`, in order.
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

/// `recordedClipUrls`: `url_private` of each `slack_audio` file. A payload
/// whose `files` does not match the zod shape yields no URLs at all.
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

/// `voiceClips`: attachments whose URL is a recorded clip, or an audio/video
/// attachment named `audio_message*`. Returns attachment indices.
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

/// `say`: append a transcript to the message text and to its paragraphs.
fn say(message: &mut Message, text: &str) {
    message.text = if message.text.is_empty() {
        text.to_owned()
    } else {
        format!("{}\n\n{text}", message.text)
    };
    message.paragraphs.push(text.to_owned());
}

/// `detach`: remove the given attachment indices from one message.
fn detach(message: &mut Message, indices: &[usize]) {
    let mut index = 0;
    message.attachments.retain(|_| {
        let keep = !indices.contains(&index);
        index += 1;
        keep
    });
}

/// `sentence`: capitalize the first character and end with a period.
fn sentence(fragment: &str) -> String {
    let mut chars = fragment.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => ".".to_owned(),
    }
}

/// `providerFailure`. Auth, quota and rejected-model errors need settings;
/// everything else is retried.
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

/// The result of one clip before `transcribeAttachment` wraps it.
enum ClipResult {
    Transcript(String),
    Failed(ClipFailure),
}

/// `transcribeClip`: download, size check, then the provider call. An empty
/// transcript is the same as no speech.
fn transcribe_clip<S: SpeechToText>(
    adapter: &S,
    selection: &S::Selection,
    fetch: &Fetch,
    mime_type: &str,
) -> Result<ClipResult, ProviderError> {
    let Some(audio) = fetch() else {
        return Ok(ClipResult::Failed(download_failed()));
    };
    if audio.len() > MAX_CLIP_BYTES {
        return Ok(ClipResult::Failed(too_long()));
    }
    match adapter.transcribe(selection, &audio, mime_type)? {
        Some(transcript) if !transcript.is_empty() => Ok(ClipResult::Transcript(transcript)),
        _ => Ok(ClipResult::Failed(ClipFailure {
            reason: "No speech was detected in the clip.".to_owned(),
            fix: Fix::Rerecord,
        })),
    }
}

/// `transcribeAttachment`: the declared-size and missing-download checks run
/// before the clip is transcribed on a worker thread under `timeout`. A late
/// result is dropped. A provider call that never returns keeps its worker
/// thread until it does: Rust cannot cancel a thread, and the JS
/// `Promise.race` leaves the call running the same way. A worker that cannot
/// be spawned fails the clip instead of panicking. `timeout` is a parameter so
/// tests can shorten it; the reported message always names [`VOICE_CLIP_TIMEOUT`].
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
    let (sender, receiver) = mpsc::channel();
    let adapter = Arc::clone(adapter);
    let selection = selection.clone();
    let spawned = thread::Builder::new().spawn(move || {
        let result = transcribe_clip(adapter.as_ref(), &selection, &fetch, &mime_type);
        // The receiver is gone after a timeout; the late result is dropped.
        let _ = sender.send(result);
    });
    if spawned.is_err() {
        // No worker ran, so the clip fails as an unclassified provider error.
        return ClipResult::Failed(provider_failure(&unclassified_error()));
    }
    match receiver.recv_timeout(timeout) {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => ClipResult::Failed(provider_failure(&error)),
        Err(RecvTimeoutError::Timeout) => ClipResult::Failed(timed_out()),
        // The worker panicked before it sent a result. JS would see a throw
        // from the provider call, which is an unclassified error here.
        Err(RecvTimeoutError::Disconnected) => {
            ClipResult::Failed(provider_failure(&unclassified_error()))
        }
    }
}

/// The error a provider call is treated as when no classified error exists:
/// a worker panic or a failed worker spawn.
fn unclassified_error() -> ProviderError {
    ProviderError {
        kind: "unknown".to_owned(),
        fragment: "the speech-to-text provider returned an error".to_owned(),
    }
}

/// `resolveSettingsFactory`: the run's factory id, otherwise the home
/// factory's id when its model scope is not `factory`. The home lookup runs
/// only without a run factory. `effectiveModelScope(scope, "session")` maps
/// `hybrid` to `user` and otherwise returns the scope, so only `factory`
/// is excluded.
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

/// `transcribeAll`: one settings choice for the whole batch, then each clip
/// in order. Transcripts are appended to their message.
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

/// `transcribeVoiceClips` with [`VOICE_CLIP_TIMEOUT`].
///
/// `adapter` is `None` when the account has no credentials service (the JS
/// `!deps.modelCredentials` path). `sender` is `None` for an unlinked sender.
/// Returns `Err` only when the run factory lookup rejects.
pub fn transcribe_voice_clips<S: SpeechToText, F: FactoryLookup>(
    messages: &mut [Message],
    sender: Option<&Sender>,
    adapter: Option<&Arc<S>>,
    factories: &F,
) -> Result<ClipReport, LookupFailed> {
    transcribe_voice_clips_within(messages, sender, adapter, factories, VOICE_CLIP_TIMEOUT)
}

/// [`transcribe_voice_clips`] with an explicit per-clip timeout.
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
            reason: "Voice clips need a linked Mastra account with a speech-to-text API key."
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
