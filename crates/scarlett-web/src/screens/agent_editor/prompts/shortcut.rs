#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Press<'a> {
    pub(super) key: &'a str,
    pub(super) modified: bool,
    pub(super) composing: bool,
    pub(super) handled: bool,
    pub(super) repeated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Ancestor {
    pub(super) tag: String,
    pub(super) role: Option<String>,
    pub(super) editable: Option<String>,
}

impl Ancestor {
    fn takes_keys(&self) -> bool {
        matches!(
            self.tag.to_ascii_lowercase().as_str(),
            "input" | "textarea" | "select" | "dialog"
        ) || self
            .editable
            .as_deref()
            .is_some_and(|editable| !editable.eq_ignore_ascii_case("false"))
            || matches!(
                self.role.as_deref(),
                Some(
                    "combobox"
                        | "listbox"
                        | "menu"
                        | "menuitem"
                        | "option"
                        | "dialog"
                        | "alertdialog"
                )
            )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Shortcut {
    Create,
    Row(Step),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Step {
    Previous,
    Next,
    PageUp,
    PageDown,
    First,
    Last,
}

const ROWS_PER_JUMP: usize = 10;

impl Step {
    pub(super) fn from_key(key: &str) -> Option<Self> {
        match key {
            "ArrowUp" => Some(Self::Previous),
            "ArrowDown" => Some(Self::Next),
            "PageUp" => Some(Self::PageUp),
            "PageDown" => Some(Self::PageDown),
            "Home" => Some(Self::First),
            "End" => Some(Self::Last),
            _ => None,
        }
    }

    pub(super) const fn target(self, active: usize, count: usize, in_list: bool) -> Option<usize> {
        let Some(last) = count.checked_sub(1) else {
            return None;
        };
        let wanted = match self {
            Self::Previous | Self::Next if !in_list => active,
            Self::Previous => active.saturating_sub(1),
            Self::Next => active + 1,
            Self::PageUp => active.saturating_sub(ROWS_PER_JUMP),
            Self::PageDown => active + ROWS_PER_JUMP,
            Self::First => 0,
            Self::Last => last,
        };
        Some(if wanted > last { last } else { wanted })
    }
}

pub(super) fn page_shortcut(
    press: Press<'_>,
    ancestors: impl IntoIterator<Item = Ancestor>,
) -> Option<Shortcut> {
    if press.modified || press.composing || press.handled {
        return None;
    }
    let shortcut = match Step::from_key(press.key) {
        Some(Step::First | Step::Last) => None,
        Some(step) => Some(Shortcut::Row(step)),
        None => {
            (press.key.eq_ignore_ascii_case("c") && !press.repeated).then_some(Shortcut::Create)
        }
    }?;
    (!ancestors.into_iter().any(|ancestor| ancestor.takes_keys())).then_some(shortcut)
}
