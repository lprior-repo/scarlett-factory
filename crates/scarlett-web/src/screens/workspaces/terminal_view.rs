use dioxus::prelude::*;

use super::terminal_emulator::{Cell, Cursor, Frame, color_value};

pub fn terminal_grid(frame: &Frame) -> Element {
    let width = f64::from(frame.cols) * super::terminal_emulator::CELL_WIDTH;
    rsx! {
        div {
            class: "font-mono text-sm leading-none",
            style: "width: {width}px; min-width: 100%;",
            "data-alternate-screen": "{frame.alternate_screen}",
            for (row_index, row) in frame.rows.iter().enumerate() {
                div {
                    key: "{row_index}",
                    class: "flex h-4",
                    for (col_index, cell) in row.cells.iter().enumerate() {
                        {terminal_cell(cell, frame.cursor, row_index as u16, col_index as u16)}
                    }
                }
            }
        }
    }
}

fn terminal_cell(cell: &Cell, cursor: Option<Cursor>, row: u16, col: u16) -> Element {
    let width = if cell.wide_continuation {
        0.0
    } else if cell.wide {
        super::terminal_emulator::CELL_WIDTH * 2.0
    } else {
        super::terminal_emulator::CELL_WIDTH
    };
    let cursor_style = if cursor.is_some_and(|cursor| cursor.row == row && cursor.col == col) {
        "box-shadow: inset 0 0 0 1px #d7dce2;"
    } else {
        ""
    };
    let style = format!(
        "display: inline-block; flex: 0 0 {width}px; width: {width}px; height: 16px; overflow: hidden; white-space: pre; color: {}; background-color: {}; font-weight: {}; font-style: {}; text-decoration: {}; opacity: {}; {cursor_style}",
        color_value(&cell.foreground, false),
        color_value(&cell.background, true),
        if cell.bold { "700" } else { "400" },
        if cell.italic { "italic" } else { "normal" },
        if cell.underline { "underline" } else { "none" },
        if cell.dim { "0.65" } else { "1" },
    );
    rsx! {
        span {
            key: "{col}",
            style,
            aria_hidden: if cell.wide_continuation { "true" } else { "false" },
            "{cell.text}"
        }
    }
}
