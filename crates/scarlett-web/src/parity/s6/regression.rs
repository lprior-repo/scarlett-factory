use std::cell::RefCell;
use std::rc::Rc;

use super::api::{WorkspaceSearchResult, merge_search_hits, skill_file_path};
use super::terminal::{
    TerminalFrame, TerminalSocket, TerminalSocketBox, close_socket, terminal_dimensions,
};
use super::terminal_emulator::TerminalEmulator;
use super::workspace::{normalize_folder_path, valid_workspace_mutation_path};
use super::{ClientError, SkillSearchResult, WorkspaceSearchKind};

#[derive(Default)]
struct RecordingSocket {
    frames: Vec<TerminalFrame>,
    closed: bool,
}

impl TerminalSocket for RecordingSocket {
    fn send(&mut self, frame: TerminalFrame) -> Result<(), ClientError> {
        self.frames.push(frame);
        Ok(())
    }

    fn close(&mut self) {
        self.closed = true;
    }
}

#[test]
fn terminal_parser_preserves_split_utf8_sequences() {
    let mut terminal = TerminalEmulator::default();
    terminal.process(&[0xf0, 0x9f]);
    assert_eq!(terminal.frame().rows[0].cells[0].text, " ");
    terminal.process(&[0x98, 0x80]);
    assert_eq!(terminal.frame().rows[0].cells[0].text, "😀");
}

#[test]
fn terminal_dimensions_are_bounded_for_degenerate_elements() {
    assert_eq!(terminal_dimensions(800.0, 400.0), (100, 25));
    assert_eq!(terminal_dimensions(0.0, -1.0), (1, 1));
    assert_eq!(terminal_dimensions(f64::NAN, f64::INFINITY), (1, 1));
    assert_eq!(terminal_dimensions(f64::MAX, f64::MAX), (500, 500));
}

#[test]
fn closing_a_terminal_sends_close_before_closing_the_socket() {
    let socket = Rc::new(RefCell::new(RecordingSocket::default()));
    let boxed = TerminalSocketBox(socket.clone());
    close_socket(&boxed).unwrap();
    let socket = socket.borrow();
    assert_eq!(socket.frames, vec![TerminalFrame::Close]);
    assert!(socket.closed);
}

#[test]
fn workspace_mutation_paths_reject_parent_traversal() {
    assert_eq!(normalize_folder_path("/docs/./guides/"), "docs/guides");
    assert!(valid_workspace_mutation_path("docs/guides"));
    assert!(!valid_workspace_mutation_path("../outside"));
    assert!(!valid_workspace_mutation_path("docs/../outside"));
    assert!(!valid_workspace_mutation_path(""));
}

#[test]
fn search_merge_removes_chunk_suffixes_and_preserves_skill_paths() {
    let files = vec![WorkspaceSearchResult {
        id: "docs/guide.md#chunk-2".into(),
        score: 0.4,
    }];
    let skills = vec![SkillSearchResult {
        skill_name: "Guide".into(),
        source: "acme/skills/guide".into(),
        score: 0.9,
        skill_path: Some("docs/guide.md".into()),
    }];
    assert_eq!(skill_file_path(&skills[0]), "docs/guide.md/SKILL.md");
    let hits = merge_search_hits(files, Vec::new());
    assert_eq!(hits[0].path, "docs/guide.md");
    let hits = merge_search_hits(Vec::new(), skills);
    assert_eq!(hits[0].kind, WorkspaceSearchKind::Skill);
    assert_eq!(hits[0].path, "docs/guide.md/SKILL.md");
}
