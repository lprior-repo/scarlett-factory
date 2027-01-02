use std::{sync::LazyLock, time::Duration};

use axum::{
    extract::ws::{Message, WebSocket, WebSocketUpgrade},
    http::{HeaderMap, StatusCode, Version, header},
    response::Response,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use rig_reqwest::reqwest;
use serde_json::{Map, Value, json};
use tokio::{sync::Semaphore, time::timeout};
use tokio_tungstenite::{WebSocketStream, tungstenite::{
    Message as ProviderMessage,
    handshake::{client::generate_key, derive_accept_key},
    protocol::{Role, WebSocketConfig},
}};
use url::Url;

use super::{
    PersistentReserveError, ProjectReads, Scope, api_keys, cors, key_for, native_json, provider,
    rate_limited_response, reserve_persistent_rate_limit, unavailable,
};

const MODEL: &str = "gpt-realtime";
const AUDIO_BYTES: usize = 48_000;
const MIN_TURN_BYTES: usize = 4_800;
const MAX_TURN_BYTES: usize = 48_000 * 120;
const COMMAND_BYTES: usize = 65_536;
const PROVIDER_BYTES: usize = 262_144;
const INSTRUCTIONS_BYTES: usize = 16_384;
const IO_TIMEOUT: Duration = Duration::from_secs(10);
const SESSION_TIMEOUT: Duration = Duration::from_secs(900);
static ACTIVE: Semaphore = Semaphore::const_new(32);
static HTTP: LazyLock<Result<reqwest::Client, reqwest::Error>> = LazyLock::new(|| {
    reqwest::Client::builder()
        .http1_only()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .build()
});

type ProviderSocket = WebSocketStream<reqwest::Upgraded>;

pub(in crate::units) async fn connect(
    storage: &ProjectReads,
    scope: &Scope,
    headers: &HeaderMap,
    upgrade: WebSocketUpgrade,
    instructions: String,
) -> Response {
    let keys = match api_keys(&storage.pool, &storage.sandbox_env_key, scope, headers).await {
        Ok(keys) => keys,
        Err(response) => return response,
    };
    let Some(key) = key_for(&keys, "openai") else {
        return failure(StatusCode::BAD_REQUEST, "No realtime voice provider configured", headers);
    };
    let Ok(permit) = ACTIVE.try_acquire() else {
        return failure(StatusCode::TOO_MANY_REQUESTS, "Voice session capacity reached", headers);
    };
    let mut quota = match reserve_persistent_rate_limit(&storage.pool, scope).await {
        Ok(quota) => quota,
        Err(PersistentReserveError::Limited(delay)) => return cors(rate_limited_response(delay), headers),
        Err(PersistentReserveError::Storage) => return unavailable(headers),
    };
    let Ok(Ok(upstream)) = timeout(IO_TIMEOUT, open(key)).await else {
        if quota.release().await.is_err() {
            return unavailable(headers);
        }
        return failure(StatusCode::BAD_GATEWAY, "Could not connect to realtime voice provider", headers);
    };
    if quota.commit().await.is_err() {
        return unavailable(headers);
    }
    upgrade.max_frame_size(COMMAND_BYTES)
        .max_message_size(COMMAND_BYTES)
        .write_buffer_size(0)
        .max_write_buffer_size(PROVIDER_BYTES)
        .protocols(["scarlett.voice"])
        .on_upgrade(move |socket| async move {
            let _permit = permit;
            serve(socket, upstream, instructions).await;
        })
}

fn failure(status: StatusCode, message: &str, headers: &HeaderMap) -> Response {
    native_json(status, json!({"error":message}), headers)
}

async fn open(key: &str) -> Result<ProviderSocket, ()> {
    let client = HTTP.as_ref().map_err(|_| ())?;
    let mut url = Url::parse(&provider::openai_base_url()).map_err(|_| ())?;
    if url.scheme() != "https" && !(url.scheme() == "http" && url.host_str() == Some("127.0.0.1")) {
        return Err(());
    }
    let path = format!("{}/realtime", url.path().trim_end_matches('/'));
    url.set_path(&path);
    url.set_query(None);
    url.query_pairs_mut().append_pair("model", MODEL);
    let nonce = generate_key();
    let expected = derive_accept_key(nonce.as_bytes());
    let response = client.get(url)
        .version(Version::HTTP_11)
        .bearer_auth(key)
        .header(header::CONNECTION, "Upgrade")
        .header(header::UPGRADE, "websocket")
        .header(header::SEC_WEBSOCKET_VERSION, "13")
        .header(header::SEC_WEBSOCKET_KEY, nonce)
        .send().await.map_err(|_| ())?;
    if response.status() != StatusCode::SWITCHING_PROTOCOLS
        || response.headers().contains_key(header::SEC_WEBSOCKET_EXTENSIONS)
        || response.headers().contains_key(header::SEC_WEBSOCKET_PROTOCOL)
        || !has_token(response.headers(), header::UPGRADE, "websocket")
        || !has_token(response.headers(), header::CONNECTION, "upgrade")
        || response.headers().get(header::SEC_WEBSOCKET_ACCEPT).and_then(|value| value.to_str().ok()) != Some(expected.as_str())
    {
        return Err(());
    }
    let io = response.upgrade().await.map_err(|_| ())?;
    let config = WebSocketConfig::default().write_buffer_size(0)
        .max_write_buffer_size(PROVIDER_BYTES)
        .max_message_size(Some(PROVIDER_BYTES)).max_frame_size(Some(PROVIDER_BYTES));
    Ok(WebSocketStream::from_raw_socket(io, Role::Client, Some(config)).await)
}

fn has_token(headers: &HeaderMap, name: header::HeaderName, token: &str) -> bool {
    headers.get_all(name).iter().filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(',')).any(|value| value.trim().eq_ignore_ascii_case(token))
}

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum Event {
    Audio = 1,
    Transcript = 2,
    ToolCall = 4,
    ResponseDone = 8,
}

#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    AddInstructions { instructions: String },
    AddTools { tools: Vec<Tool> },
    Answer,
    Close,
    Subscribe { event: Event },
    Unsubscribe { event: Event },
    UpdateConfig { voice: String },
    ToolResult { call_id: String, output: Value },
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Tool {
    name: String,
    description: String,
    parameters: Map<String, Value>,
}

struct Session {
    instructions: String,
    tools: Vec<Tool>,
    subscriptions: u8,
    voice: String,
    audio_pending: usize,
    voice_locked: bool,
}

enum Output {
    Send(Value),
    Answer { commit_audio: bool },
    Subscription { event: Event, enabled: bool },
    Close,
}

impl Session {
    fn new(mut instructions: String) -> Self {
        instructions.truncate(instructions.floor_char_boundary(INSTRUCTIONS_BYTES));
        Self {
            instructions,
            tools: Vec::new(),
            subscriptions: 0,
            voice: "alloy".to_owned(),
            audio_pending: 0,
            voice_locked: false,
        }
    }

    fn initial(&self) -> Value {
        update(json!({
            "instructions":self.instructions, "output_modalities":["audio"],
            "audio":{
                "input":{"format":{"type":"audio/pcm","rate":24000},"turn_detection":null},
                "output":{"format":{"type":"audio/pcm","rate":24000},"voice":self.voice}
            }
        }))
    }

    fn command(&mut self, command: Command) -> Result<Output, &'static str> {
        match command {
            Command::AddInstructions { instructions } => self.add_instructions(&instructions),
            Command::AddTools { tools } => self.add_tools(tools),
            Command::Answer if (1..MIN_TURN_BYTES).contains(&self.audio_pending) => {
                Err("Send at least 100 milliseconds of audio before answering")
            }
            Command::Answer => {
                self.voice_locked = true;
                Ok(Output::Answer { commit_audio: std::mem::take(&mut self.audio_pending) != 0 })
            }
            Command::Close => Ok(Output::Close),
            Command::Subscribe { event } => Ok(self.subscribe(event, true)),
            Command::Unsubscribe { event } => Ok(self.subscribe(event, false)),
            Command::UpdateConfig { voice } => self.change_voice(voice),
            Command::ToolResult { call_id, output } if valid_id(&call_id) => Ok(Output::Send(json!({
                "type":"conversation.item.create",
                "item":{"type":"function_call_output","call_id":call_id,"output":output.to_string()}
            }))),
            Command::ToolResult { .. } => Err("Invalid tool call identifier"),
        }
    }

    fn append_audio(&mut self, audio: &[u8]) -> Result<Output, &'static str> {
        if audio.is_empty() || audio.len() > AUDIO_BYTES || audio.len() % 2 != 0 {
            return Err("Audio must be nonempty PCM16 with at most 48000 bytes per frame");
        }
        if self.audio_pending + audio.len() > MAX_TURN_BYTES {
            return Err("Answer before sending more than two minutes of audio");
        }
        self.audio_pending += audio.len();
        Ok(Output::Send(json!({"type":"input_audio_buffer.append","audio":STANDARD.encode(audio)})))
    }

    fn add_instructions(&mut self, instructions: &str) -> Result<Output, &'static str> {
        let text = instructions.trim();
        if text.is_empty() || self.instructions.len() + text.len() + 1 > INSTRUCTIONS_BYTES {
            return Err("Invalid or oversized instructions");
        }
        if !self.instructions.is_empty() {
            self.instructions.push('\n');
        }
        self.instructions.push_str(text);
        Ok(Output::Send(update(json!({"instructions":self.instructions}))))
    }

    fn add_tools(&mut self, tools: Vec<Tool>) -> Result<Output, &'static str> {
        if tools.is_empty() || self.tools.len() + tools.len() > 8 {
            return Err("A voice session accepts one to eight client tools");
        }
        let mut names: std::collections::HashSet<&str> = self.tools.iter().map(|tool| tool.name.as_str()).collect();
        if !tools.iter().all(|tool| tool.valid() && names.insert(&tool.name)) {
            return Err("Invalid or duplicate client tool");
        }
        self.tools.extend(tools);
        let tools: Vec<_> = self.tools.iter().map(|tool| json!({
            "type":"function", "name":tool.name, "description":tool.description,
            "parameters":tool.parameters
        })).collect();
        Ok(Output::Send(update(json!({"tools":tools}))))
    }

    fn subscribe(&mut self, event: Event, enabled: bool) -> Output {
        if enabled {
            self.subscriptions |= event as u8;
        } else {
            self.subscriptions &= !(event as u8);
        }
        Output::Subscription { event, enabled }
    }

    fn change_voice(&mut self, voice: String) -> Result<Output, &'static str> {
        if self.voice_locked || !matches!(voice.as_str(), "alloy" | "ash" | "ballad" | "coral" | "echo" | "sage" | "shimmer" | "verse" | "marin" | "cedar") {
            return Err("Voice must be supported and set before the first answer");
        }
        self.voice = voice;
        Ok(Output::Send(update(json!({"audio":{"output":{"voice":self.voice}}}))))
    }
}

impl Tool {
    fn valid(&self) -> bool {
        valid_id(&self.name) && self.description.len() <= 512
            && self.parameters.get("type").and_then(Value::as_str) == Some("object")
            && serde_json::to_vec(&self.parameters).is_ok_and(|value| value.len() <= 4096)
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

fn update(mut session: Value) -> Value {
    session["type"] = json!("realtime");
    json!({"type":"session.update", "session":session})
}

async fn serve(mut client: WebSocket, mut upstream: ProviderSocket, instructions: String) {
    let mut session = Session::new(instructions);
    let outcome = timeout(SESSION_TIMEOUT, async {
        send_provider(&mut upstream, session.initial()).await?;
        exchange(&mut client, &mut upstream, &mut session).await
    }).await;
    if !matches!(outcome, Ok(Ok(()))) {
        let _ = send_client(&mut client, json!({"type":"error","message":"Realtime voice session ended"})).await;
    }
    tokio::join!(
        async { let _ = timeout(IO_TIMEOUT, client.send(Message::Close(None))).await; },
        async { let _ = timeout(IO_TIMEOUT, upstream.close(None)).await; },
    );
}

async fn exchange(client: &mut WebSocket, upstream: &mut ProviderSocket, session: &mut Session) -> Result<(), ()> {
    loop {
        tokio::select! {
            input = client.next() => match input {
                Some(Ok(message)) if !matches!(message, Message::Close(_)) => {
                    if !handle_client(client, upstream, session, message).await? {
                        return Ok(());
                    }
                }
                _ => return Ok(()),
            },
            input = upstream.next() => match input {
                Some(Ok(ProviderMessage::Text(message))) => forward(client, session, message.as_str()).await?,
                Some(Ok(ProviderMessage::Ping(_))) => timeout(IO_TIMEOUT, upstream.flush()).await.map_err(|_| ())?.map_err(|_| ())?,
                Some(Ok(ProviderMessage::Pong(_) | ProviderMessage::Binary(_))) => (),
                _ => return Err(()),
            },
        }
    }
}

async fn handle_client(
    client: &mut WebSocket, upstream: &mut ProviderSocket, session: &mut Session, message: Message,
) -> Result<bool, ()> {
    let output = match message {
        Message::Binary(audio) => session.append_audio(&audio),
        Message::Text(text) => serde_json::from_str::<Command>(text.as_str())
            .map_err(|_| "Invalid voice command").and_then(|cmd| session.command(cmd)),
        _ => return Ok(true),
    };
    match output {
        Ok(Output::Send(value)) => send_provider(upstream, value).await?,
        Ok(Output::Answer { commit_audio }) => {
            if commit_audio {
                send_provider(upstream, json!({"type":"input_audio_buffer.commit"})).await?;
            }
            send_provider(upstream, json!({"type":"response.create"})).await?;
        }
        Ok(Output::Subscription { event, enabled }) => {
            send_client(client, json!({"type":"subscription","event":event.name(),"enabled":enabled})).await?;
        }
        Ok(Output::Close) => return Ok(false),
        Err(message) => send_client(client, json!({"type":"error","message":message})).await?,
    }
    Ok(true)
}

impl Event {
    fn name(self) -> &'static str {
        match self {
            Self::Audio => "audio",
            Self::Transcript => "transcript",
            Self::ToolCall => "tool_call",
            Self::ResponseDone => "response_done",
        }
    }
}

async fn forward(client: &mut WebSocket, session: &Session, text: &str) -> Result<(), ()> {
    let mut event: Value = serde_json::from_str(text).map_err(|_| ())?;
    let enabled = |kind: Event| session.subscriptions & kind as u8 != 0;
    let message = match event["type"].as_str() {
        Some("session.updated") => json!({"type":"session_updated"}),
        Some("error") => json!({"type":"error","message":"Realtime voice provider rejected a command"}),
        Some("response.output_audio.delta") if enabled(Event::Audio) => {
            let audio = event["delta"].as_str().ok_or(())?;
            let audio = STANDARD.decode(audio).map_err(|_| ())?;
            return timeout(IO_TIMEOUT, client.send(Message::Binary(audio.into())))
                .await.map_err(|_| ())?.map_err(|_| ());
        }
        Some("response.output_audio_transcript.delta") if enabled(Event::Transcript) => {
            json!({"type":"transcript","delta":event.get_mut("delta").map(Value::take).ok_or(())?})
        }
        Some("response.function_call_arguments.done") if enabled(Event::ToolCall) => {
            json!({"type":"tool_call","name":event.get_mut("name").map(Value::take).ok_or(())?,"call_id":event.get_mut("call_id").map(Value::take).ok_or(())?,"arguments":event.get_mut("arguments").map(Value::take).ok_or(())?})
        }
        Some("response.done") if enabled(Event::ResponseDone) => {
            json!({"type":"response_done","status":event.pointer_mut("/response/status").map(Value::take).ok_or(())?})
        }
        _ => return Ok(()),
    };
    send_client(client, message).await
}

async fn send_provider(upstream: &mut ProviderSocket, value: Value) -> Result<(), ()> {
    timeout(IO_TIMEOUT, upstream.send(ProviderMessage::Text(value.to_string().into())))
        .await.map_err(|_| ())?.map_err(|_| ())
}

async fn send_client(client: &mut WebSocket, value: Value) -> Result<(), ()> {
    timeout(IO_TIMEOUT, client.send(Message::Text(value.to_string().into())))
        .await.map_err(|_| ())?.map_err(|_| ())
}
