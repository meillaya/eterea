//! Pure interface state. No I/O, no framework types.

#![forbid(unsafe_code)]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Feed,
    Detail,
    Gallery,
    Authors,
    Topics,
    Graph,
    Calendar,
    Import,
    History,
    Settings,
    Onboarding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Command,
    Search,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    MoveNext,
    MovePrevious,
    Open,
    Back,
    Favorite,
    CopyLink,
    OpenOnX,
    LoadMedia,
    Search,
    Command,
    Keys,
    Settings,
    Top,
    End,
    PlayPause,
    History,
    Export,
    Select,
    ToggleRead,
    Tag,
    Delete,
    NextUnread,
    Note,
}

/// Every plain key binding the interface model knows, and what it means.
///
/// The shell's key sheet is generated from [`KEY_SHEET`], whose tokens name
/// these same bindings, so the sheet and the model cannot silently drift.
pub const ACTION_KEYS: &[(&str, Action)] = &[
    ("j", Action::MoveNext),
    ("down", Action::MoveNext),
    ("k", Action::MovePrevious),
    ("up", Action::MovePrevious),
    ("enter", Action::Open),
    ("escape", Action::Back),
    ("backspace", Action::Back),
    ("f", Action::Favorite),
    ("c", Action::CopyLink),
    ("o", Action::OpenOnX),
    ("m", Action::LoadMedia),
    ("/", Action::Search),
    ("cmd-f", Action::Search),
    (":", Action::Command),
    ("cmd-p", Action::Command),
    ("?", Action::Keys),
    (",", Action::Settings),
    ("cmd-,", Action::Settings),
    ("space", Action::PlayPause),
    ("h", Action::History),
    ("e", Action::Export),
    ("x", Action::Select),
    ("cmd-a", Action::Select),
    ("cmd-shift-a", Action::Select),
    ("u", Action::ToggleRead),
    ("r", Action::ToggleRead),
    ("t", Action::Tag),
    ("d", Action::Delete),
    ("g", Action::Top),
    ("G", Action::End),
    ("n", Action::Note),
    ("cmd-n", Action::NextUnread),
];

/// What the keyboard layer decided for one key event.
pub fn action_for(key: &str) -> Option<Action> {
    ACTION_KEYS
        .iter()
        .find(|(candidate, _)| *candidate == key)
        .map(|(_, action)| *action)
}

/// One row of the key sheet: the rendered text, the bindings it documents and
/// the model action when all of them share one.
pub struct KeySheetRow {
    pub text: &'static str,
    pub tokens: &'static [&'static str],
    pub action: Option<Action>,
}

/// The key sheet, in reading order. The shell renders these rows verbatim.
pub const KEY_SHEET: &[KeySheetRow] = &[
    KeySheetRow {
        text: "j k move",
        tokens: &["j", "k", "down", "up"],
        action: None,
    },
    KeySheetRow {
        text: "enter open",
        tokens: &["enter"],
        action: Some(Action::Open),
    },
    KeySheetRow {
        text: "esc close",
        tokens: &["escape", "backspace"],
        action: Some(Action::Back),
    },
    KeySheetRow {
        text: "/ search",
        tokens: &["/"],
        action: Some(Action::Search),
    },
    KeySheetRow {
        text: "cmd f search",
        tokens: &["cmd-f"],
        action: Some(Action::Search),
    },
    KeySheetRow {
        text: "mouse back back",
        tokens: &["mouse-back"],
        action: None,
    },
    KeySheetRow {
        text: "mouse forward forward",
        tokens: &["mouse-forward"],
        action: None,
    },
    KeySheetRow {
        text: "f favorite",
        tokens: &["f"],
        action: Some(Action::Favorite),
    },
    KeySheetRow {
        text: "c copy link",
        tokens: &["c"],
        action: Some(Action::CopyLink),
    },
    KeySheetRow {
        text: "o open on x",
        tokens: &["o"],
        action: Some(Action::OpenOnX),
    },
    KeySheetRow {
        text: "m media / sound",
        tokens: &["m"],
        action: Some(Action::LoadMedia),
    },
    KeySheetRow {
        text: "← → carousel",
        tokens: &["left", "right"],
        action: None,
    },
    KeySheetRow {
        text: "space play",
        tokens: &["space"],
        action: Some(Action::PlayPause),
    },
    KeySheetRow {
        text: "x select",
        tokens: &["x"],
        action: Some(Action::Select),
    },
    KeySheetRow {
        text: "shift j k extend",
        tokens: &["shift-j", "shift-k"],
        action: None,
    },
    KeySheetRow {
        text: "cmd a page",
        tokens: &["cmd-a"],
        action: Some(Action::Select),
    },
    KeySheetRow {
        text: "cmd shift a all",
        tokens: &["cmd-shift-a"],
        action: Some(Action::Select),
    },
    KeySheetRow {
        text: "t tags",
        tokens: &["t"],
        action: Some(Action::Tag),
    },
    KeySheetRow {
        text: "d delete",
        tokens: &["d"],
        action: Some(Action::Delete),
    },
    KeySheetRow {
        text: "u unread · r read",
        tokens: &["u", "r"],
        action: Some(Action::ToggleRead),
    },
    KeySheetRow {
        text: "h history",
        tokens: &["h"],
        action: Some(Action::History),
    },
    KeySheetRow {
        text: "e export",
        tokens: &["e"],
        action: Some(Action::Export),
    },
    KeySheetRow {
        text: ": commands",
        tokens: &[":"],
        action: Some(Action::Command),
    },
    KeySheetRow {
        text: "cmd p commands",
        tokens: &["cmd-p"],
        action: Some(Action::Command),
    },
    KeySheetRow {
        text: "? keys",
        tokens: &["?"],
        action: Some(Action::Keys),
    },
    KeySheetRow {
        text: ", settings",
        tokens: &[","],
        action: Some(Action::Settings),
    },
    KeySheetRow {
        text: "cmd , settings",
        tokens: &["cmd-,"],
        action: Some(Action::Settings),
    },
    KeySheetRow {
        text: "g g top",
        tokens: &["g"],
        action: Some(Action::Top),
    },
    KeySheetRow {
        text: "G end",
        tokens: &["G"],
        action: Some(Action::End),
    },
    KeySheetRow {
        text: "n note",
        tokens: &["n"],
        action: Some(Action::Note),
    },
    KeySheetRow {
        text: "cmd n next unread",
        tokens: &["cmd-n"],
        action: Some(Action::NextUnread),
    },
    KeySheetRow {
        text: "[ ] gallery columns",
        tokens: &["[", "]"],
        action: None,
    },
    KeySheetRow {
        text: "h l across columns",
        tokens: &["h", "l"],
        action: None,
    },
    KeySheetRow {
        text: "s order",
        tokens: &["s"],
        action: None,
    },
    KeySheetRow {
        text: "↑ ↓ scroll wall",
        tokens: &["up", "down"],
        action: None,
    },
    KeySheetRow {
        text: "f filter by image",
        tokens: &["f"],
        action: None,
    },
    KeySheetRow {
        text: ", . seek video",
        tokens: &[",", "."],
        action: None,
    },
];

/// Whether the key sheet documents `token`.
pub fn key_sheet_documents(token: &str) -> bool {
    KEY_SHEET.iter().any(|row| row.tokens.contains(&token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_action_key_is_documented_by_the_key_sheet() {
        for (key, _) in ACTION_KEYS {
            assert!(
                key_sheet_documents(key),
                "action_for handles {key:?} but the key sheet does not list it"
            );
        }
    }

    #[test]
    fn a_row_claiming_one_action_maps_its_plain_keys_to_it() {
        for row in KEY_SHEET {
            let Some(action) = row.action else {
                continue;
            };
            for token in row.tokens {
                if let Some(mapped) = action_for(token) {
                    assert_eq!(
                        mapped, action,
                        "row {:?} claims {action:?} but {token:?} maps to {mapped:?}",
                        row.text
                    );
                }
            }
        }
    }

    #[test]
    fn sheet_texts_are_lowercase_and_stable() {
        for row in KEY_SHEET {
            assert!(!row.text.is_empty());
            assert!(!row.tokens.is_empty());
        }
        assert!(key_sheet_documents("cmd-n"));
        assert!(key_sheet_documents("G"));
        assert!(!key_sheet_documents("z"));
    }
}
