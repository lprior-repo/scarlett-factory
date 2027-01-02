use super::{agentvoiceparity::{PROJECT, add_factory_key, seed_project}, *};
use axum::extract::ws::{Message as Frame, WebSocket, WebSocketUpgrade};
use futures_util::{SinkExt, StreamExt};
use tokio::{net::{TcpListener, TcpStream}, task::JoinSet};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::{Message, client::IntoClientRequest}};

const PATH: &str = "/api/agents/code-agent/voice/session";
const PCM: [u8; 4800] = [11; 4800];
const OUTPUT: &[u8] = &[42, 0, 13, 0];
type Client = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[tokio::test]
async fn voice_socket_streams_audio_and_applies_controls_in_order() -> TestResult {
    if std::env::var_os("SCARLETT_LOOPBACK_CONTRACT").is_none() {
        let app = Router::new().route("/v1/realtime", axum::routing::get(provider_upgrade));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/v1", listener.local_addr()?);
        let mut servers = JoinSet::new();
        servers.spawn(async move { axum::serve(listener, app).await });
        return run_with_provider(&base, "unused-by-factory-voice").await;
    }
    let fx = fixture().await?;
    crate::units::web_voice::ensure_schema(&fx.pool).await?;
    seed_project(&fx).await?;
    add_factory_key(&fx).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = router_for(&fx).await?;
    let mut servers = JoinSet::new();
    servers.spawn(async move { axum::serve(listener, app).await });
    let mut request = format!("ws://{address}{PATH}").into_client_request()?;
    request.headers_mut().insert(header::ORIGIN, format!("http://{address}").parse()?);
    request.headers_mut().insert(header::HOST, format!("{address}").parse()?);
    request.headers_mut().insert(header::SEC_WEBSOCKET_PROTOCOL, format!("scarlett.voice, scarlett.project.{PROJECT}").parse()?);
    let (mut client, _) = timeout(Duration::from_secs(5), connect_async(request)).await??;
    assert_eq!(json_frame(&mut client).await?["type"], "session_updated");
    command(&mut client, json!({"type":"add_instructions","instructions":"Respond in short sentences."})).await?;
    command(&mut client, json!({"type":"add_tools","tools":[{"name":"lookup","description":"Get a catalog entry","parameters":{"type":"object"}}]})).await?;
    command(&mut client, json!({"type":"update_config","voice":"coral"})).await?;
    for _ in 0..3 {
        assert_eq!(json_frame(&mut client).await?["type"], "session_updated");
    }
    audio_turn(&mut client).await?;
    Ok(())
}

async fn audio_turn(client: &mut Client) -> TestResult {
    for event in ["audio", "transcript", "tool_call", "response_done"] {
        command(client, json!({"type":"subscribe","event":event})).await?;
        assert_eq!(json_frame(client).await?, json!({"type":"subscription","event":event,"enabled":true}));
    }
    client.send(Message::Binary(vec![1].into())).await?;
    assert_eq!(json_frame(client).await?["type"], "error");
    client.send(Message::Binary(PCM.to_vec().into())).await?;
    command(client, json!({"type":"answer"})).await?;
    assert_eq!(frame(client).await?, Message::Binary(OUTPUT.to_vec().into()));
    assert_eq!(json_frame(client).await?, json!({"type":"transcript","delta":"Catalog match"}));
    assert_eq!(json_frame(client).await?, json!({"type":"tool_call","name":"lookup","call_id":"call_catalog","arguments":"{}"}));
    assert_eq!(json_frame(client).await?, json!({"type":"response_done","status":"completed"}));
    command(client, json!({"type":"unsubscribe","event":"audio"})).await?;
    assert_eq!(json_frame(client).await?, json!({"type":"subscription","event":"audio","enabled":false}));
    command(client, json!({"type":"tool_result","call_id":"call_catalog","output":{"name":"orange"}})).await?;
    command(client, json!({"type":"answer"})).await?;
    assert_eq!(json_frame(client).await?, json!({"type":"response_done","status":"completed"}));
    command(client, json!({"type":"close"})).await?;
    assert!(matches!(frame(client).await?, Message::Close(_)));
    Ok(())
}

async fn frame(client: &mut Client) -> TestResult<Message> {
    Ok(timeout(Duration::from_secs(5), client.next()).await?.ok_or("voice connection ended early")??)
}

async fn json_frame(client: &mut Client) -> TestResult<Value> {
    Ok(serde_json::from_str(frame(client).await?.to_text()?)?)
}

async fn command(client: &mut Client, value: Value) -> TestResult {
    client.send(Message::Text(value.to_string().into())).await?;
    Ok(())
}

async fn provider_upgrade(upgrade: WebSocketUpgrade) -> axum::response::Response {
    upgrade.on_upgrade(|mut socket| async move {
        if let Err(error) = provider(&mut socket).await {
            eprintln!("{error}");
        }
    })
}

async fn provider(socket: &mut WebSocket) -> TestResult {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    let initial = provider_input(socket).await?;
    assert_eq!(initial["session"]["audio"]["input"]["format"]["rate"], 24_000);
    let own_prompt = initial["session"]["instructions"].as_str().ok_or("missing agent instructions")?;
    provider_event(socket, json!({"type":"session.updated"})).await?;
    let instructions = provider_input(socket).await?;
    assert_eq!(instructions["session"]["instructions"], format!("{own_prompt}\nRespond in short sentences."));
    provider_event(socket, json!({"type":"session.updated"})).await?;
    let tools = provider_input(socket).await?;
    assert_eq!(tools["session"]["tools"][0]["name"], "lookup");
    provider_event(socket, json!({"type":"session.updated"})).await?;
    let config = provider_input(socket).await?;
    assert_eq!(config["session"]["audio"]["output"]["voice"], "coral");
    provider_event(socket, json!({"type":"session.updated"})).await?;
    let audio = provider_input(socket).await?;
    assert_eq!(audio, json!({"type":"input_audio_buffer.append","audio":STANDARD.encode(PCM)}));
    assert_eq!(provider_input(socket).await?["type"], "input_audio_buffer.commit");
    assert_eq!(provider_input(socket).await?["type"], "response.create");
    let audio = json!({"type":"response.output_audio.delta","delta":STANDARD.encode(OUTPUT)});
    let done = json!({"type":"response.done","response":{"status":"completed"}});
    provider_event(socket, audio.clone()).await?;
    provider_event(socket, json!({"type":"response.output_audio_transcript.delta","delta":"Catalog match"})).await?;
    provider_event(socket, json!({"type":"response.function_call_arguments.done","name":"lookup","call_id":"call_catalog","arguments":"{}"})).await?;
    provider_event(socket, done.clone()).await?;
    let result = provider_input(socket).await?;
    assert_eq!(result["item"]["call_id"], "call_catalog");
    assert_eq!(result["item"]["output"], "{\"name\":\"orange\"}");
    assert_eq!(provider_input(socket).await?["type"], "response.create");
    provider_event(socket, audio).await?;
    provider_event(socket, done).await?;
    assert!(matches!(socket.recv().await, Some(Ok(Frame::Close(_)))));
    Ok(())
}

async fn provider_input(socket: &mut WebSocket) -> TestResult<Value> {
    let Some(Ok(Frame::Text(text))) = socket.recv().await else {
        return Err("expected a provider command".into());
    };
    Ok(serde_json::from_str(text.as_str())?)
}

async fn provider_event(socket: &mut WebSocket, value: Value) -> TestResult {
    socket.send(Frame::Text(value.to_string().into())).await?;
    Ok(())
}

#[tokio::test]
async fn voice_socket_refuses_foreign_origins_and_unknown_agents_before_provider_access() -> TestResult {
    let fx = fixture().await?;
    seed_project(&fx).await?;
    let router = router_for(&fx).await?;
    for (path, origin, expected) in [
        (PATH, "https://unrelated.example", StatusCode::FORBIDDEN),
        ("/api/agents/unknown/voice/session", "http://localhost", StatusCode::NOT_FOUND),
    ] {
        let response = router.clone().oneshot(Request::builder().uri(path)
            .header(header::HOST, "localhost").header(header::ORIGIN, origin)
            .header("x-scarlett-project", PROJECT).body(Body::empty())?).await?;
        assert_eq!(response.status(), expected);
    }
    Ok(())
}
