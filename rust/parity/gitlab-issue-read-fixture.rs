use std::error::Error;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;

const PROJECT: &str = r#"{"id":740,"path_with_namespace":"omp/fixture"}"#;
const ISSUE: &str = r##"[{"id":74017,"iid":17,"project_id":740,"title":"Synthetic fixture issue","description":"A read-only local fixture.","state":"opened","weight":2,"web_url":"http://gitlab.example/omp/fixture/-/issues/17","created_at":"2026-01-02T03:04:05.000Z","updated_at":"2026-01-03T04:05:06.000Z","user_notes_count":2,"author":{"name":"Fixture Author","username":"fixture-author"},"assignee":{"name":"Fixture Assignee","username":"fixture-assignee"},"assignees":[{"name":"Fixture Assignee","username":"fixture-assignee"}],"labels":[{"name":"parity","color":"#123456"}]}]"##;
const NOTES: &str = r#"[{"id":1,"body":"Synthetic note","system":false,"created_at":"2026-01-04T05:06:07.000Z","author":{"name":"Fixture Commenter","username":"fixture-commenter"}},{"id":2,"body":"Synthetic system note","system":true,"created_at":"2026-01-04T05:07:08.000Z","author":{"name":"Fixture Bot","username":"fixture-bot"}}]"#;
const USER: &str = r#"{"id":1,"username":"fixture-user","name":"Fixture User"}"#;

fn main() -> Result<(), Box<dyn Error>> {
    let port: u16 = std::env::args().nth(1).ok_or("missing fixture port")?.parse()?;
    let log = PathBuf::from(std::env::args().nth(2).ok_or("missing request-log path")?);
    let listener = TcpListener::bind(("127.0.0.1", port))?;
    listener.incoming().try_for_each(|stream| -> Result<(), Box<dyn Error>> {
        serve(stream?, &log)
    })
}

fn serve(stream: TcpStream, log: &PathBuf) -> Result<(), Box<dyn Error>> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line == "\r\n" || line.is_empty() {
            break;
        }
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().ok_or("missing request method")?;
    let path = parts.next().ok_or("missing request path")?;
    if path == "/health" {
        return respond(reader.get_mut(), 200, "ok");
    }
    let mut file = OpenOptions::new().create(true).append(true).open(log)?;
    writeln!(file, "{method} {path}")?;
    let (status, body) = response(method, path);
    respond(reader.get_mut(), status, body)
}

fn response<'a>(method: &str, path: &'a str) -> (u16, &'a str) {
    if method != "GET" {
        return (405, r#"{"error":"read_only_fixture"}"#);
    }
    match path {
        "/api/v4/user" => (200, USER),
        "/api/v4/projects/99/members/all?query=alice&page=1&per_page=100" => (200, r#"[{"username":"alice-smith","access_level":50},{"username":"Alice","access_level":30,"state":"active"}]"#),
        "/api/v4/projects/99/issues?iids%5B%5D=7&state=all&scope=all&with_labels_details=true" => (200, r#"[{"iid":7,"author":{"username":"alice"}}]"#),
        "/api/v4/projects/99/merge_requests/7" => (200, r#"{"author":{"username":"alice"}}"#),
        "/api/v4/projects/99/issues?iids%5B%5D=42&state=all&scope=all&with_labels_details=true" => (200, r#"[{"iid":42,"project_id":99,"title":"Linked issue","state":"opened","web_url":"https://127.0.0.1:44123/octo/repo/-/issues/42","labels":["ready"],"author":{"username":"alice"}}]"#),
        "/api/v4/projects/99/merge_requests/43" => (200, r#"{"iid":43,"project_id":99,"title":"Linked review","state":"opened","web_url":"https://127.0.0.1:44123/octo/repo/-/merge_requests/43","source_branch":"linked-review","target_branch":"main","labels":[],"author":{"username":"alice"}}"#),
        "/api/v4/projects/740" => (200, PROJECT),
        "/api/v4/projects/740/issues/17/notes?order_by=created_at&sort=asc&page=1&per_page=100" => (200, NOTES),
        value if value.starts_with("/api/v4/projects/740/issues?") && value.contains("state=opened") => (200, "[]"),
        value if value.starts_with("/api/v4/projects/740/issues?") && value.contains("iids%5B%5D=17") => (200, ISSUE),
        value if value.starts_with("/api/v4/projects/740/issues?") && value.contains("iids%5B%5D=18") => (200, "[]"),
        _ => (404, r#"{"message":"fixture route not found"}"#),
    }
}

fn respond(stream: &mut TcpStream, status: u16, body: &str) -> Result<(), Box<dyn Error>> {
    let reason = if status == 200 { "OK" } else if status == 404 { "Not Found" } else { "Method Not Allowed" };
    write!(stream, "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())?;
    stream.flush()?;
    Ok(())
}
