use super::{
    Arc, BrowserScope, BrowserSession, Cdp, CdpMessage, Runtime, START_TIMEOUT, cdp_command,
    timeout, watch,
};
use axum::extract::ws::{Message, Utf8Bytes, WebSocket};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};

#[derive(Default, Clone)]
struct Frame {
    data: Option<Utf8Bytes>,
    url: Option<Utf8Bytes>,
    viewport: Option<(u64, u64)>,
}
pub(super) struct Cast {
    latest: watch::Receiver<Frame>,
    task: tokio::task::JoinHandle<()>,
}
impl Drop for Cast {
    fn drop(&mut self) {
        self.task.abort();
    }
}
impl BrowserSession {
    async fn subscribe(&self) -> Result<Arc<Cast>, String> {
        let mut current = self.cast.lock().await;
        if let Some(cast) = current.upgrade()
            && !cast.task.is_finished()
        {
            return Ok(cast);
        }
        let mut cdp = self.connect().await?;
        cdp_command(&mut cdp, 1, "Page.enable", json!({})).await?;
        let tree = cdp_command(&mut cdp, 2, "Page.getFrameTree", json!({})).await?;
        let url = tree["frameTree"]["frame"]["url"]
            .as_str()
            .map(|url| url.to_owned().into());
        let (tx, latest) = watch::channel(Frame {
            url,
            ..Frame::default()
        });
        let start = json!({"id":3,"method":"Page.startScreencast","params":{"format":"jpeg","quality":80,"maxWidth":1280,"maxHeight":900,"everyNthFrame":1}});
        cdp.send(CdpMessage::Text(start.to_string().into()))
            .await
            .map_err(|e| e.to_string())?;
        let cast = Arc::new(Cast {
            latest,
            task: tokio::spawn(capture(cdp, tx)),
        });
        *current = Arc::downgrade(&cast);
        Ok(cast)
    }
}
async fn capture(mut cdp: Cdp, latest: watch::Sender<Frame>) {
    while let Some(Ok(message)) = cdp.next().await {
        let CdpMessage::Text(text) = message else {
            continue;
        };
        let Ok(mut event) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if event["id"] == 3 && event.get("error").is_some() {
            break;
        }
        match event["method"].as_str() {
            Some("Page.frameNavigated") if event["params"]["frame"].get("parentId").is_none() => {
                if let Value::String(url) = event["params"]["frame"]["url"].take() {
                    latest.send_modify(|f| {
                        f.url = Some(url.into());
                        f.data = None;
                    });
                }
            }
            Some("Page.screencastFrame") => {
                let params = &mut event["params"];
                let ack = json!({"id":4,"method":"Page.screencastFrameAck","params":{"sessionId":params["sessionId"]}});
                if cdp
                    .send(CdpMessage::Text(ack.to_string().into()))
                    .await
                    .is_err()
                {
                    break;
                }
                let meta = &params["metadata"];
                let dimensions = meta["deviceWidth"]
                    .as_u64()
                    .zip(meta["deviceHeight"].as_u64());
                if let Value::String(data) = params["data"].take()
                    && data.len() <= 8 * 1024 * 1024
                {
                    latest.send_modify(|f| {
                        f.viewport = dimensions;
                        f.data = Some(data.into());
                    });
                }
            }
            _ => {}
        }
    }
}
async fn send(ws: &mut WebSocket, data: impl Into<Utf8Bytes>) -> Result<(), ()> {
    timeout(START_TIMEOUT, ws.send(Message::Text(data.into())))
        .await
        .map_err(|_| ())?
        .map_err(|_| ())
}
async fn status(ws: &mut WebSocket, status: &str) -> Result<(), ()> {
    send(ws, json!({"status":status}).to_string()).await
}
async fn wait_session(
    ws: &mut WebSocket,
    rt: &Runtime,
    key: &BrowserScope,
) -> Option<Arc<BrowserSession>> {
    let mut changes = rt.changes.subscribe();
    if let Some(session) = rt.lookup(key).await {
        return Some(session);
    }
    status(ws, "browser_closed").await.ok()?;
    loop {
        tokio::select! {
            result=changes.changed()=>{result.ok()?;if let Some(session)=rt.lookup(key).await{return Some(session);}}
            input=ws.recv()=>if !matches!(input,Some(Ok(message)) if !matches!(message,Message::Close(_))){return None;}
        }
    }
}
pub(super) async fn serve(mut ws: WebSocket, rt: Arc<Runtime>, key: BrowserScope) {
    if status(&mut ws, "connected").await.is_err() {
        return;
    }
    let Some(session) = wait_session(&mut ws, &rt, &key).await else {
        return;
    };
    if status(&mut ws, "browser_starting").await.is_err() {
        return;
    }
    let _ = relay(&mut ws, &session).await;
    let _ = status(&mut ws, "browser_closed").await;
}
async fn relay(ws: &mut WebSocket, session: &BrowserSession) -> Result<(), ()> {
    let mut closed = session.closed.subscribe();
    if *closed.borrow() {
        return Ok(());
    }
    let cast = session.subscribe().await.map_err(|_| ())?;
    let mut frames = cast.latest.clone();
    frames.mark_changed();
    let mut last_viewport = None;
    let mut last_url = None;
    let mut input = None;
    status(ws, "streaming").await?;
    loop {
        tokio::select! {
            _=closed.changed()=>return Ok(()),
            changed=frames.changed()=>{
                changed.map_err(|_|())?;
                let frame=frames.borrow_and_update().clone();
                if frame.url!=last_url && let Some(url)=&frame.url {send(ws,json!({"url":url.as_str()}).to_string()).await?;last_url=frame.url;}
                if frame.viewport!=last_viewport && let Some((width,height))=frame.viewport {send(ws,json!({"viewport":{"width":width,"height":height}}).to_string()).await?;last_viewport=frame.viewport;}
                if let Some(data)=frame.data {send(ws,data).await?;}
            }
            message=ws.recv()=>match message {
                Some(Ok(Message::Text(text)))=>{
                    if let Ok(event)=serde_json::from_str::<Value>(&text) && valid_input(&event){
                        let (method,params)=if event["type"]=="mouse"{("Input.dispatchMouseEvent",mouse_params(&event))}else{("Input.dispatchKeyEvent",keyboard_params(&event))};
                        if input.is_none(){input=Some(session.connect().await.map_err(|_|())?);}
                        cdp_command(input.as_mut().ok_or(())?,1,method,params).await.map_err(|_|())?;
                    }
                }
                None|Some(Err(_))|Some(Ok(Message::Close(_)))=>return Ok(()),
                _=>{}
            }
        }
    }
}
fn valid_input(input: &Value) -> bool {
    match input["type"].as_str() {
        Some("mouse") => {
            matches!(
                input["eventType"].as_str(),
                Some("mousePressed" | "mouseReleased" | "mouseMoved" | "mouseWheel")
            ) && input["x"].is_number()
                && input["y"].is_number()
                && input.get("button").is_none_or(Value::is_string)
                && input.get("deltaX").is_none_or(Value::is_number)
                && input.get("deltaY").is_none_or(Value::is_number)
        }
        Some("keyboard") => {
            matches!(
                input["eventType"].as_str(),
                Some("keyDown" | "keyUp" | "char")
            ) && ["key", "code", "text"]
                .iter()
                .any(|field| input[*field].is_string())
                && input.get("modifiers").is_none_or(Value::is_number)
        }
        _ => false,
    }
}

fn mouse_params(input: &Value) -> Value {
    let mut params = json!({"type":input["eventType"],"x":input["x"],"y":input["y"]});
    for key in ["button", "clickCount", "deltaX", "deltaY", "modifiers"] {
        if let Some(value) = input.get(key) {
            params[key] = value.clone();
        }
    }
    params
}

fn keyboard_params(input: &Value) -> Value {
    let mut params = json!({"type":input["eventType"]});
    for key in ["key", "code", "text", "modifiers"] {
        if let Some(value) = input.get(key) {
            params[key] = value.clone();
        }
    }
    params
}
