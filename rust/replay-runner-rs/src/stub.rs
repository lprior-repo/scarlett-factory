use std::error::Error;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::Value;

use crate::effects::{BoxFuture, RowStore, ServerControl};
use crate::error::ReplayError;
use crate::plan::ReplayPlan;

pub struct StubState {
    up: AtomicBool,
    done: AtomicBool,
    ready_fails_first: AtomicUsize,
    intake_status: AtomicUsize,
    events: Mutex<Vec<(String, String)>>,
    intake_requests: Mutex<Vec<Value>>,
    generations: Mutex<Vec<u32>>,
}

impl StubState {
    fn new(events: Vec<(String, String)>) -> Arc<Self> {
        Arc::new(Self {
            up: AtomicBool::new(false),
            done: AtomicBool::new(false),
            ready_fails_first: AtomicUsize::new(0),
            intake_status: AtomicUsize::new(200),
            events: Mutex::new(events),
            intake_requests: Mutex::new(Vec::new()),
            generations: Mutex::new(Vec::new()),
        })
    }

    pub fn generations(&self) -> Result<Vec<u32>, Box<dyn Error>> {
        let guard = self
            .generations
            .lock()
            .map_err(|_| String::from("generations lock poisoned"))?;
        Ok(guard.clone())
    }
}

pub struct StubServer {
    state: Arc<StubState>,
    handle: Option<thread::JoinHandle<()>>,
    base_url: String,
}

impl StubServer {
    pub fn start(events: Vec<(String, String)>) -> Result<StubServer, Box<dyn Error>> {
        let state = StubState::new(events);
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let shared = Arc::clone(&state);
        let handle = thread::spawn(move || serve(listener, shared));
        Ok(StubServer {
            state,
            handle: Some(handle),
            base_url: format!("http://127.0.0.1:{port}"),
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn shared_state(&self) -> Arc<StubState> {
        Arc::clone(&self.state)
    }

    pub fn set_ready_fails_first(&self, count: usize) {
        self.state.ready_fails_first.store(count, Ordering::SeqCst);
    }

    pub fn set_intake_status(&self, status: u16) {
        self.state
            .intake_status
            .store(status as usize, Ordering::SeqCst);
    }

    pub fn intake_requests(&self) -> Result<Vec<Value>, Box<dyn Error>> {
        let guard = self
            .state
            .intake_requests
            .lock()
            .map_err(|_| String::from("intake lock poisoned"))?;
        Ok(guard.clone())
    }

    pub fn shutdown(&mut self) {
        self.state.done.store(true, Ordering::SeqCst);
        let wake = self.base_url.trim_start_matches("http://").to_owned();
        let _ = TcpStream::connect(&wake);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve(listener: TcpListener, state: Arc<StubState>) {
    for stream in listener.incoming() {
        if state.done.load(Ordering::SeqCst) {
            break;
        }
        let Ok(stream) = stream else { break };
        let _ = handle_connection(stream, &state);
    }
}

fn handle_connection(mut stream: TcpStream, state: &StubState) -> Result<(), Box<dyn Error>> {
    let head = read_head(&mut stream)?;
    let (method, path) = parse_request_line(&head);
    if let Some(length) = parse_content_length(&head) {
        let mut buf = vec![0u8; length];
        read_exact(&mut stream, &mut buf)?;
        let body = String::from_utf8_lossy(&buf).into_owned();
        if method == "POST" {
            return handle_post(&mut stream, state, &body);
        }
    }
    if !state.up.load(Ordering::SeqCst) {
        return Ok(());
    }
    if method == "POST" {
        return handle_post(&mut stream, state, "");
    }
    let _ = path;
    handle_get(&mut stream, state)
}

fn read_head(stream: &mut TcpStream) -> std::io::Result<String> {
    let mut head: Vec<u8> = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte)? != 1 {
            break;
        }
        head.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

fn read_exact(stream: &mut TcpStream, buf: &mut [u8]) -> std::io::Result<()> {
    let mut filled = 0;
    while filled < buf.len() {
        let read = stream.read(&mut buf[filled..])?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    Ok(())
}

fn parse_request_line(head: &str) -> (String, String) {
    let first_line = head.lines().next().unwrap_or_default();
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let path = parts.next().unwrap_or_default().to_owned();
    (method, path)
}

fn parse_content_length(head: &str) -> Option<usize> {
    for line in head.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("content-length") {
            return value.trim().parse::<usize>().ok();
        }
    }
    None
}

fn handle_get(stream: &mut TcpStream, state: &StubState) -> Result<(), Box<dyn Error>> {
    let fails = state.ready_fails_first.load(Ordering::SeqCst);
    if fails > 0 {
        state.ready_fails_first.fetch_sub(1, Ordering::SeqCst);
        return write_response(
            stream,
            "HTTP/1.1 503 Service Unavailable",
            "application/json",
            b"{\"ok\":false}",
        );
    }
    write_response(
        stream,
        "HTTP/1.1 200 OK",
        "application/json",
        b"{\"ok\":true}",
    )
}

fn handle_post(
    stream: &mut TcpStream,
    state: &StubState,
    body: &str,
) -> Result<(), Box<dyn Error>> {
    let request: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if let Ok(mut requests) = state.intake_requests.lock() {
        requests.push(request);
    }
    let status = state.intake_status.load(Ordering::SeqCst);
    if status == 200 {
        let events = state
            .events
            .lock()
            .map_err(|_| String::from("events lock poisoned"))?
            .clone();
        let mut sse = String::new();
        for (name, data) in events {
            sse.push_str(&format!("event: {name}\ndata: {data}\n\n"));
        }
        write_response(
            stream,
            "HTTP/1.1 200 OK",
            "text/event-stream",
            sse.as_bytes(),
        )
    } else {
        write_response(
            stream,
            &format!("HTTP/1.1 {status} Status"),
            "application/json",
            b"{\"ok\":false}",
        )
    }
}

fn write_response(
    stream: &mut TcpStream,
    status_line: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), Box<dyn Error>> {
    write!(
        stream,
        "{status_line}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

pub struct StubServerControl {
    state: Arc<StubState>,
    generation: u32,
}

impl StubServerControl {
    pub fn new(state: Arc<StubState>) -> Self {
        Self {
            state,
            generation: 0,
        }
    }
}

impl ServerControl for StubServerControl {
    fn start<'a>(&'a mut self, _plan: &'a ReplayPlan) -> BoxFuture<'a, Result<u32, ReplayError>> {
        Box::pin(async move {
            self.generation += 1;
            self.state.up.store(true, Ordering::SeqCst);
            if let Ok(mut generations) = self.state.generations.lock() {
                generations.push(self.generation);
            }
            Ok(self.generation)
        })
    }

    fn stop<'a>(&'a mut self) -> BoxFuture<'a, Result<u32, ReplayError>> {
        Box::pin(async move {
            self.state.up.store(false, Ordering::SeqCst);
            Ok(self.generation)
        })
    }
}

pub struct StubRowStore {
    pub first: Vec<Value>,
    pub second: Vec<Value>,
    calls: Arc<AtomicUsize>,
}

impl StubRowStore {
    pub fn new(first: Vec<Value>, second: Vec<Value>) -> Self {
        Self {
            first,
            second,
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub fn call_counter(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.calls)
    }
}

impl RowStore for StubRowStore {
    fn fetch_rows<'a>(
        &'a self,
        _plan: &'a ReplayPlan,
    ) -> BoxFuture<'a, Result<Vec<Value>, ReplayError>> {
        Box::pin(async move {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(if call == 0 {
                self.first.clone()
            } else {
                self.second.clone()
            })
        })
    }
}
