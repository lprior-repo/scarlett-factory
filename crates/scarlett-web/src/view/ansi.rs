#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Colour {
    index: u8,
    bright: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Style {
    fg: Option<Colour>,
    bg: Option<Colour>,
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) text: String,
    pub(crate) style: Style,
}

impl Style {
    pub(crate) fn classes(&self) -> String {
        let mut classes = String::new();
        let mut push = |name: &str| {
            if !classes.is_empty() {
                classes.push(' ');
            }
            classes.push_str(name);
        };
        if let Some(colour) = self.fg {
            push(&colour_class("fg", colour));
        }
        if let Some(colour) = self.bg {
            push(&colour_class("bg", colour));
        }
        if self.bold {
            push("ansi-bold");
        }
        if self.dim {
            push("ansi-dim");
        }
        if self.italic {
            push("ansi-italic");
        }
        if self.underline {
            push("ansi-underline");
        }
        classes
    }

    pub(crate) fn is_plain(&self) -> bool {
        *self == Self::default()
    }
}

fn colour_class(layer: &str, colour: Colour) -> String {
    if colour.bright {
        format!("ansi-{layer}-bright-{}", colour.index)
    } else {
        format!("ansi-{layer}-{}", colour.index)
    }
}

pub(crate) fn parse_line(input: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut style = Style::default();
    let mut text = String::new();
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\u{1b}' => {
                let mut next_style = style;
                consume_escape(&mut chars, &mut next_style);
                if next_style != style {
                    flush(&mut spans, &mut text, style);
                    style = next_style;
                }
            }
            '\t' => text.push('\t'),
            ch if ch.is_control() => {}
            ch => text.push(ch),
        }
    }
    flush(&mut spans, &mut text, style);
    spans
}

fn flush(spans: &mut Vec<Span>, text: &mut String, style: Style) {
    if !text.is_empty() {
        spans.push(Span {
            text: std::mem::take(text),
            style,
        });
    }
}

fn consume_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, style: &mut Style) {
    match chars.next() {
        Some('[') => consume_csi(chars, style),
        Some(']' | 'P' | 'X' | '^' | '_') => consume_string(chars),
        _ => {}
    }
}

fn consume_csi(chars: &mut std::iter::Peekable<std::str::Chars<'_>>, style: &mut Style) {
    let mut params = String::new();
    while let Some(&ch) = chars.peek() {
        match ch {
            '\u{30}'..='\u{3f}' | '\u{20}'..='\u{2f}' => {
                params.push(ch);
                chars.next();
            }
            '\u{40}'..='\u{7e}' => {
                chars.next();
                if ch == 'm' {
                    apply_sgr(&params, style);
                }
                return;
            }
            _ => return,
        }
    }
}

fn consume_string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while let Some(ch) = chars.next() {
        match ch {
            '\u{7}' | '\u{9c}' => return,
            '\u{1b}' if chars.peek() == Some(&'\\') => {
                chars.next();
                return;
            }
            _ => {}
        }
    }
}

fn parse_param(part: &str) -> Option<u16> {
    if part.is_empty() {
        return Some(0);
    }
    match part.parse::<u16>() {
        Ok(number) => Some(number),
        Err(_) => None,
    }
}

fn apply_sgr(params: &str, style: &mut Style) {
    let mut codes = params.split([';', ':']).map(parse_param);
    while let Some(code) = codes.next() {
        let Some(code) = code else {
            return;
        };
        match code {
            0 => *style = Style::default(),
            1 => style.bold = true,
            2 => style.dim = true,
            3 => style.italic = true,
            4 => style.underline = true,
            22 => {
                style.bold = false;
                style.dim = false;
            }
            23 => style.italic = false,
            24 => style.underline = false,
            30..=37 => style.fg = Some(basic(code - 30, false)),
            39 => style.fg = None,
            40..=47 => style.bg = Some(basic(code - 40, false)),
            49 => style.bg = None,
            90..=97 => style.fg = Some(basic(code - 90, true)),
            100..=107 => style.bg = Some(basic(code - 100, true)),
            38 | 48 => {
                let Some(colour) = extended(&mut codes) else {
                    return;
                };
                if code == 38 {
                    style.fg = Some(colour);
                } else {
                    style.bg = Some(colour);
                }
            }
            _ => {}
        }
    }
}

fn basic(offset: u16, bright: bool) -> Colour {
    let index = match u8::try_from(offset) {
        Ok(index) if index < 8 => index,
        _ => 7,
    };
    Colour { index, bright }
}

fn next_channel(codes: &mut impl Iterator<Item = Option<u16>>) -> Option<u8> {
    match u8::try_from(codes.next()??) {
        Ok(channel) => Some(channel),
        Err(_) => None,
    }
}

fn extended(codes: &mut impl Iterator<Item = Option<u16>>) -> Option<Colour> {
    match codes.next()?? {
        5 => Some(from_256(next_channel(codes)?)),
        2 => {
            let red = next_channel(codes)?;
            let green = next_channel(codes)?;
            let blue = next_channel(codes)?;
            Some(from_rgb(red, green, blue))
        }
        _ => None,
    }
}

fn from_256(value: u8) -> Colour {
    match value {
        0..=7 => Colour {
            index: value,
            bright: false,
        },
        8..=15 => Colour {
            index: value - 8,
            bright: true,
        },
        16..=231 => {
            let cube = value - 16;
            let level = |component: u8| if component >= 3 { 255 } else { 0 };
            let (red, green, blue) = (cube / 36, (cube / 6) % 6, cube % 6);
            let mut colour = from_rgb(level(red), level(green), level(blue));
            colour.bright = red.max(green).max(blue) == 5;
            colour
        }
        232..=255 => {
            let grey = 8 + 10 * (value - 232);
            from_rgb(grey, grey, grey)
        }
    }
}

fn from_rgb(red: u8, green: u8, blue: u8) -> Colour {
    let bit = |channel: u8, weight: u8| if channel >= 128 { weight } else { 0 };
    let index = bit(red, 1) | bit(green, 2) | bit(blue, 4);
    let top = red.max(green).max(blue);
    let grey = red == green && green == blue;
    if grey {
        return match top {
            0..=63 => Colour {
                index: 0,
                bright: false,
            },
            64..=127 => Colour {
                index: 0,
                bright: true,
            },
            128..=191 => Colour {
                index: 7,
                bright: false,
            },
            192..=255 => Colour {
                index: 7,
                bright: true,
            },
        };
    }
    Colour {
        index,
        bright: top >= 224,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(spans: &[Span]) -> String {
        spans.iter().map(|span| span.text.as_str()).collect()
    }

    #[test]
    fn colours_become_classes_and_reset_ends_them() {
        let spans = parse_line("ok \u{1b}[1;31mfail\u{1b}[0m done");
        assert_eq!(text_of(&spans), "ok fail done");
        assert_eq!(spans.len(), 3);
        assert!(spans[0].style.is_plain() && spans[2].style.is_plain());
        assert_eq!(spans[1].style.classes(), "ansi-fg-1 ansi-bold");
    }

    #[test]
    fn bright_background_and_256_colours_map_to_classes() {
        let spans = parse_line("\u{1b}[102mA\u{1b}[38;5;9mB\u{1b}[38;2;10;250;10mC");
        assert_eq!(spans[0].style.classes(), "ansi-bg-bright-2");
        assert_eq!(
            spans[1].style.classes(),
            "ansi-fg-bright-1 ansi-bg-bright-2"
        );
        assert_eq!(
            spans[2].style.classes(),
            "ansi-fg-bright-2 ansi-bg-bright-2"
        );
    }

    #[test]
    fn unknown_and_malformed_sequences_never_reach_the_text() {
        let hostile = "a\u{1b}[2Jb\u{1b}]0;<script>alert(1)</script>\u{7}c\u{1b}[31";
        let spans = parse_line(hostile);
        assert_eq!(text_of(&spans), "abc");
        assert_eq!(text_of(&parse_line("x\u{1b}")), "x");
        assert_eq!(
            text_of(&parse_line("x\u{1b}]8;;http://e\u{1b}\\link")),
            "xlink"
        );
        assert_eq!(text_of(&parse_line("p\u{1b}[99999999999mq")), "pq");
    }

    #[test]
    fn markup_and_control_characters_are_kept_as_text_only() {
        let spans = parse_line("<b>bold</b>\r\u{8}x");
        assert_eq!(text_of(&spans), "<b>bold</b>x");
    }

    #[test]
    fn truncated_extended_colour_is_ignored() {
        let spans = parse_line("\u{1b}[38;5mtext");
        assert_eq!(text_of(&spans), "text");
        assert!(spans[0].style.is_plain());
    }
}
