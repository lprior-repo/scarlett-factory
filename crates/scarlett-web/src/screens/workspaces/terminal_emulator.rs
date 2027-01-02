use std::num::NonZeroU16;

use dioxus::prelude::{Key, Modifiers};
use vt100::{Color, Parser};

pub const SCROLLBACK_LINES: usize = 1_000;
pub const CELL_WIDTH: f64 = 8.0;
pub const CELL_HEIGHT: f64 = 16.0;

pub struct TerminalEmulator {
    parser: Parser,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub rows: Vec<Row>,
    pub cursor: Option<Cursor>,
    pub cols: u16,
    pub row_count: u16,
    pub alternate_screen: bool,
    pub application_cursor: bool,
    pub bracketed_paste: bool,
    pub scrollback: usize,
    pub scrollback_len: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub cells: Vec<Cell>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cell {
    pub text: String,
    pub foreground: CssColor,
    pub background: CssColor,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub wide: bool,
    pub wide_continuation: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub row: u16,
    pub col: u16,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CssColor {
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

impl TerminalEmulator {
    pub fn new(rows: u16, cols: u16) -> Self {
        let rows = NonZeroU16::new(rows.max(1)).unwrap_or(NonZeroU16::MIN);
        let cols = NonZeroU16::new(cols.max(1)).unwrap_or(NonZeroU16::MIN);
        Self {
            parser: Parser::new(rows, cols, SCROLLBACK_LINES),
        }
    }

    pub fn process(&mut self, bytes: &[u8]) {
        self.parser.process(bytes);
    }

    pub fn resize(&mut self, rows: u16, cols: u16) -> (u16, u16) {
        let rows = NonZeroU16::new(rows.max(1)).unwrap_or(NonZeroU16::MIN);
        let cols = NonZeroU16::new(cols.max(1)).unwrap_or(NonZeroU16::MIN);
        self.parser.set_size(rows, cols);
        (cols.get(), rows.get())
    }

    pub fn dimensions(&self) -> (u16, u16) {
        let (rows, cols) = self.parser.screen().size();
        (cols.get(), rows.get())
    }

    pub fn scroll(&mut self, rows: usize) {
        self.parser.screen_mut().set_scrollback(rows);
    }

    pub fn scroll_by(&mut self, delta: isize) {
        let screen = self.parser.screen();
        let current = screen.scrollback();
        let next = if delta.is_negative() {
            current.saturating_add(delta.unsigned_abs())
        } else {
            current.saturating_sub(delta.unsigned_abs())
        };
        drop(screen);
        self.scroll(next);
    }

    pub fn frame(&self) -> Frame {
        let screen = self.parser.screen();
        let (row_count, cols) = screen.size();
        let rows = (0..row_count.get())
            .map(|row| Row {
                cells: (0..cols.get())
                    .map(|col| screen.cell(row, col).map(cell).unwrap_or_else(blank_cell))
                    .collect(),
            })
            .collect();
        let (cursor_row, cursor_col) = screen.cursor_position();
        Frame {
            rows,
            cursor: (!screen.hide_cursor() && screen.scrollback() == 0).then_some(Cursor {
                row: cursor_row,
                col: cursor_col,
            }),
            cols: cols.get(),
            row_count: row_count.get(),
            alternate_screen: screen.alternate_screen(),
            application_cursor: screen.application_cursor(),
            bracketed_paste: screen.bracketed_paste(),
            scrollback: screen.scrollback(),
            scrollback_len: screen.scrollback_len(),
        }
    }

    pub fn key_bytes(&self, key: &Key, modifiers: Modifiers) -> Option<Vec<u8>> {
        encode_key(key, modifiers, self.parser.screen().application_cursor())
    }

    pub fn paste_bytes(&self, text: &str) -> Vec<u8> {
        if self.parser.screen().bracketed_paste() {
            let mut bytes = b"\x1b[200~".to_vec();
            for character in text
                .chars()
                .filter(|character| *character != '\x1b' && *character != '\u{009b}')
            {
                let mut encoded = [0; 4];
                bytes.extend_from_slice(character.encode_utf8(&mut encoded).as_bytes());
            }
            bytes.extend_from_slice(b"\x1b[201~");
            bytes
        } else {
            text.as_bytes().to_vec()
        }
    }
}

impl Default for TerminalEmulator {
    fn default() -> Self {
        Self::new(24, 80)
    }
}

fn blank_cell() -> Cell {
    Cell {
        text: " ".to_owned(),
        foreground: CssColor::Default,
        background: CssColor::Default,
        bold: false,
        dim: false,
        italic: false,
        underline: false,
        inverse: false,
        wide: false,
        wide_continuation: false,
    }
}

fn cell(cell: &vt100::Cell) -> Cell {
    let mut result = Cell {
        text: if cell.has_contents() {
            cell.contents().to_owned()
        } else {
            " ".to_owned()
        },
        foreground: css_color(cell.fgcolor()),
        background: css_color(cell.bgcolor()),
        bold: cell.bold(),
        dim: cell.dim(),
        italic: cell.italic(),
        underline: cell.underline(),
        inverse: cell.inverse(),
        wide: cell.is_wide(),
        wide_continuation: cell.is_wide_continuation(),
    };
    if result.inverse {
        std::mem::swap(&mut result.foreground, &mut result.background);
        result.inverse = false;
    }
    result
}

fn css_color(color: Color) -> CssColor {
    match color {
        Color::Default => CssColor::Default,
        Color::Idx(index) => CssColor::Indexed(index),
        Color::Rgb(red, green, blue) => CssColor::Rgb(red, green, blue),
    }
}

pub fn color_value(color: &CssColor, background: bool) -> String {
    match color {
        CssColor::Default if background => "#05080f".to_owned(),
        CssColor::Default => "#d7dce2".to_owned(),
        CssColor::Indexed(index) => indexed_color(*index),
        CssColor::Rgb(red, green, blue) => format!("rgb({red} {green} {blue})"),
    }
}

fn indexed_color(index: u8) -> String {
    const COLORS: [&str; 16] = [
        "#000000", "#cd0000", "#00cd00", "#cdcd00", "#0000ee", "#cd00cd", "#00cdcd", "#e5e5e5",
        "#7f7f7f", "#ff0000", "#00ff00", "#ffff00", "#5c5cff", "#ff00ff", "#00ffff", "#ffffff",
    ];
    match index {
        0..=15 => COLORS[usize::from(index)].to_owned(),
        16..=231 => {
            let offset = index - 16;
            let cube = |component: u8| {
                if component == 0 {
                    0
                } else {
                    55 + component * 40
                }
            };
            let red = cube(offset / 36);
            let green = cube((offset / 6) % 6);
            let blue = cube(offset % 6);
            format!("rgb({red} {green} {blue})")
        }
        232..=255 => {
            let gray = 8 + (index - 232) * 10;
            format!("rgb({gray} {gray} {gray})")
        }
    }
}

pub fn dimensions(width_px: f64, height_px: f64) -> (u16, u16) {
    fn cells(pixels: f64, cell: f64) -> u16 {
        if !pixels.is_finite() || pixels <= 0.0 {
            return 1;
        }
        (pixels / cell).floor().clamp(1.0, 500.0) as u16
    }
    (cells(width_px, CELL_WIDTH), cells(height_px, CELL_HEIGHT))
}

pub fn is_browser_shortcut(key: &Key, modifiers: Modifiers) -> bool {
    if !modifiers.ctrl() || modifiers.meta() {
        return false;
    }
    let Key::Character(text) = key else {
        return false;
    };
    match text.to_ascii_lowercase().as_str() {
        "v" => true,
        "c" => modifiers.shift(),
        _ => false,
    }
}

pub fn encode_key(key: &Key, modifiers: Modifiers, application_cursor: bool) -> Option<Vec<u8>> {
    if modifiers.meta() || is_browser_shortcut(key, modifiers) {
        return None;
    }
    if matches!(
        key,
        Key::Shift | Key::Control | Key::Alt | Key::Meta | Key::CapsLock | Key::AltGraph
    ) {
        return None;
    }
    let control = modifiers.ctrl();
    let alt = modifiers.alt();
    let shift = modifiers.shift();
    let modified = control || alt || shift;
    let modifier = u8::from(shift) + 2 * u8::from(alt) + 4 * u8::from(control);
    let special = match key {
        Key::Enter => Some(if control { vec![b'\n'] } else { vec![b'\r'] }),
        Key::Backspace => Some(if control { vec![0x08] } else { vec![0x7f] }),
        Key::Tab => Some(if shift {
            b"\x1b[Z".to_vec()
        } else {
            vec![b'\t']
        }),
        Key::Escape => Some(vec![0x1b]),
        Key::ArrowUp => Some(cursor_sequence(
            b'A',
            application_cursor,
            modified,
            modifier,
        )),
        Key::ArrowDown => Some(cursor_sequence(
            b'B',
            application_cursor,
            modified,
            modifier,
        )),
        Key::ArrowRight => Some(cursor_sequence(
            b'C',
            application_cursor,
            modified,
            modifier,
        )),
        Key::ArrowLeft => Some(cursor_sequence(
            b'D',
            application_cursor,
            modified,
            modifier,
        )),
        Key::Home => Some(cursor_sequence(
            b'H',
            application_cursor,
            modified,
            modifier,
        )),
        Key::End => Some(cursor_sequence(
            b'F',
            application_cursor,
            modified,
            modifier,
        )),
        Key::Insert => Some(tilde_sequence(2, modified, modifier)),
        Key::Delete => Some(tilde_sequence(3, modified, modifier)),
        Key::PageUp => Some(tilde_sequence(5, modified, modifier)),
        Key::PageDown => Some(tilde_sequence(6, modified, modifier)),
        Key::F1 => Some(function_sequence(1, modified, modifier)),
        Key::F2 => Some(function_sequence(2, modified, modifier)),
        Key::F3 => Some(function_sequence(3, modified, modifier)),
        Key::F4 => Some(function_sequence(4, modified, modifier)),
        Key::F5 => Some(tilde_sequence(15, modified, modifier)),
        Key::F6 => Some(tilde_sequence(17, modified, modifier)),
        Key::F7 => Some(tilde_sequence(18, modified, modifier)),
        Key::F8 => Some(tilde_sequence(19, modified, modifier)),
        Key::F9 => Some(tilde_sequence(20, modified, modifier)),
        Key::F10 => Some(tilde_sequence(21, modified, modifier)),
        Key::F11 => Some(tilde_sequence(23, modified, modifier)),
        Key::F12 => Some(tilde_sequence(24, modified, modifier)),
        Key::Character(text) => {
            let mut chars = text.chars();
            let character = chars.next()?;
            if chars.next().is_some() {
                return Some(with_alt(text.as_bytes().to_vec(), alt));
            }
            if control {
                let byte = control_byte(character)?;
                Some(with_alt(vec![byte], alt))
            } else if alt {
                Some(with_alt(text.as_bytes().to_vec(), true))
            } else {
                Some(text.as_bytes().to_vec())
            }
        }
        _ => None,
    };
    special
}

fn cursor_sequence(final_byte: u8, application: bool, modified: bool, modifier: u8) -> Vec<u8> {
    let mut bytes = if application && !modified {
        b"\x1bO".to_vec()
    } else {
        b"\x1b[".to_vec()
    };
    if modified {
        bytes.extend_from_slice(format!("1;{}", modifier + 1).as_bytes());
    }
    bytes.push(final_byte);
    bytes
}

fn tilde_sequence(number: u8, modified: bool, modifier: u8) -> Vec<u8> {
    let mut bytes = format!("\x1b[{number}").into_bytes();
    if modified {
        bytes.extend_from_slice(format!(";{}", modifier + 1).as_bytes());
    }
    bytes.push(b'~');
    bytes
}

fn function_sequence(number: u8, modified: bool, modifier: u8) -> Vec<u8> {
    let final_byte = match number {
        1 => b'P',
        2 => b'Q',
        3 => b'R',
        _ => b'S',
    };
    if modified {
        format!("\x1b[1;{}{}", modifier + 1, final_byte as char).into_bytes()
    } else {
        vec![0x1b, b'O', final_byte]
    }
}

fn control_byte(character: char) -> Option<u8> {
    match character.to_ascii_lowercase() {
        '@' => Some(0),
        'a'..='z' => Some(character.to_ascii_lowercase() as u8 - b'a' + 1),
        '[' => Some(0x1b),
        '\\' => Some(0x1c),
        ']' => Some(0x1d),
        '^' => Some(0x1e),
        '_' => Some(0x1f),
        '?' => Some(0x7f),
        ' ' => Some(0),
        _ => None,
    }
}

fn with_alt(mut bytes: Vec<u8>, alt: bool) -> Vec<u8> {
    if alt {
        bytes.insert(0, 0x1b);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emulator() -> TerminalEmulator {
        TerminalEmulator::new(4, 12)
    }

    #[test]
    fn clear_erases_the_screen_and_scrollback() {
        let mut terminal = emulator();
        terminal.process(b"one\r\ntwo\r\nthree\r\nfour\r\nfive");
        assert!(terminal.frame().scrollback_len > 0);
        terminal.process(b"\x1b[2J\x1b[3J\x1b[H");
        let frame = terminal.frame();
        assert_eq!(frame.scrollback_len, 0);
        assert!(frame.rows.iter().flat_map(|row| row.cells.iter()).all(|cell| cell.text == " "));
    }

    #[test]
    fn cursor_movement_and_colors_are_rendered_from_screen_cells() {
        let mut terminal = emulator();
        terminal.process(b"\x1b[31;44mR\x1b[0m\x1b[2;3HX");
        let frame = terminal.frame();
        assert_eq!(frame.rows[0].cells[0].text, "R");
        assert_eq!(frame.rows[0].cells[0].foreground, CssColor::Indexed(1));
        assert_eq!(frame.rows[0].cells[0].background, CssColor::Indexed(4));
        assert_eq!(frame.rows[1].cells[2].text, "X");
        assert_eq!(frame.cursor, Some(Cursor { row: 1, col: 3 }));
    }

    #[test]
    fn alternate_screen_preserves_and_restores_the_primary_grid() {
        let mut terminal = emulator();
        terminal.process(b"primary\x1b[?1049halternate");
        assert!(terminal.frame().alternate_screen);
        assert_eq!(terminal.frame().rows[0].cells[0].text, "a");
        terminal.process(b"\x1b[?1049l");
        let frame = terminal.frame();
        assert!(!frame.alternate_screen);
        assert_eq!(frame.rows[0].cells[0].text, "p");
    }

    #[test]
    fn utf8_character_split_across_messages_is_decoded_by_the_parser() {
        let mut terminal = emulator();
        terminal.process(&[0xf0, 0x9f]);
        assert_eq!(terminal.frame().rows[0].cells[0].text, " ");
        terminal.process(&[0x98, 0x80]);
        assert_eq!(terminal.frame().rows[0].cells[0].text, "😀");
        assert!(terminal.frame().rows[0].cells[1].wide_continuation);
    }

    #[test]
    fn resize_changes_the_grid_and_preserves_scrollback_bounds() {
        let mut terminal = emulator();
        terminal.process(b"123456789012\r\nnext");
        assert_eq!(terminal.resize(2, 5), (5, 2));
        let frame = terminal.frame();
        assert_eq!((frame.cols, frame.row_count), (5, 2));
        assert_eq!(frame.rows.len(), 2);
        assert!(frame.rows.iter().all(|row| row.cells.len() == 5));
        assert_eq!(terminal.dimensions(), (5, 2));
    }

    #[test]
    fn keyboard_modes_control_arrows_and_bracketed_paste() {
        let mut terminal = emulator();
        assert_eq!(
            terminal.key_bytes(&Key::ArrowUp, Modifiers::empty()),
            Some(b"\x1b[A".to_vec())
        );
        terminal.process(b"\x1b[?1h\x1b[?2004h");
        assert_eq!(
            terminal.key_bytes(&Key::ArrowUp, Modifiers::empty()),
            Some(b"\x1bOA".to_vec())
        );
        assert_eq!(
            terminal.key_bytes(&Key::Character("c".into()), Modifiers::CONTROL),
            Some(vec![3])
        );
        assert_eq!(terminal.paste_bytes("a\nb"), b"\x1b[200~a\nb\x1b[201~");
    }

    #[test]
    fn browser_clipboard_shortcuts_are_not_sent_to_the_shell() {
        let terminal = emulator();
        assert_eq!(
            terminal.key_bytes(&Key::Character("v".into()), Modifiers::CONTROL),
            None
        );
        assert_eq!(
            terminal.key_bytes(
                &Key::Character("V".into()),
                Modifiers::CONTROL | Modifiers::SHIFT
            ),
            None
        );
        assert_eq!(
            terminal.key_bytes(
                &Key::Character("C".into()),
                Modifiers::CONTROL | Modifiers::SHIFT
            ),
            None
        );
        assert_eq!(
            terminal.key_bytes(&Key::Character("c".into()), Modifiers::CONTROL),
            Some(vec![3])
        );
        assert_eq!(
            terminal.key_bytes(&Key::Character("a".into()), Modifiers::CONTROL),
            Some(vec![1])
        );
        assert_eq!(
            terminal.key_bytes(&Key::Character("v".into()), Modifiers::empty()),
            Some(b"v".to_vec())
        );
    }

    #[test]
    fn bracketed_paste_removes_control_introducers_only() {
        let mut terminal = emulator();
        let unbracketed = "a\x1b[201~\u{009b}b";
        assert_eq!(terminal.paste_bytes(unbracketed), unbracketed.as_bytes());
        terminal.process(b"\x1b[?2004h");
        assert_eq!(
            terminal.paste_bytes("before\x1b[201~after"),
            b"\x1b[200~before[201~after\x1b[201~"
        );
        assert_eq!(
            terminal.paste_bytes("before\u{009b}201~after"),
            b"\x1b[200~before201~after\x1b[201~"
        );
        assert_eq!(
            terminal.paste_bytes("before\x1b[\x1b[201~201~after"),
            b"\x1b[200~before[[201~201~after\x1b[201~"
        );
        assert_eq!(
            terminal.paste_bytes("Café 😀\n\t"),
            "\x1b[200~Café 😀\n\t\x1b[201~".as_bytes()
        );
    }

    #[test]
    fn scrollback_frame_contains_earlier_rows() {
        let mut terminal = TerminalEmulator::new(2, 5);
        terminal.process(b"zero\r\none\r\ntwo\r\nthree");
        assert_eq!(terminal.frame().rows[0].cells[0].text, "t");
        terminal.scroll(1);
        let row = terminal.frame().rows[0]
            .cells
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>();
        assert_eq!(row.trim_end(), "one");
        terminal.scroll(2);
        let row = terminal.frame().rows[0]
            .cells
            .iter()
            .map(|cell| cell.text.as_str())
            .collect::<String>();
        assert_eq!(row.trim_end(), "zero");
    }

    #[test]
    fn scrollback_is_limited_and_can_be_scrolled() {
        let mut terminal = TerminalEmulator::new(2, 4);
        for index in 0..(SCROLLBACK_LINES + 20) {
            terminal.process(format!("{index}\r\n").as_bytes());
        }
        assert_eq!(terminal.frame().scrollback_len, SCROLLBACK_LINES);
        terminal.scroll(10);
        assert_eq!(terminal.frame().scrollback, 10);
        terminal.scroll(0);
        assert_eq!(terminal.frame().scrollback, 0);
    }
}
