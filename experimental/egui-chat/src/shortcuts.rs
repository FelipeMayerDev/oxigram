use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutAction {
    SavedMessages,
    OpenPinnedChat1,
    OpenPinnedChat2,
    OpenPinnedChat3,
    OpenPinnedChat4,
    OpenPinnedChat5,
    OpenPinnedChat6,
    OpenPinnedChat7,
    OpenPinnedChat8,
    OpenArchivedChats,
    PreviousChatAlt,
    NextChatAlt,
    PreviousChatPage,
    NextChatPage,
    FirstChat,
    LastChat,
    PreviousFolder,
    NextFolder,
    ShowContacts,
    LockProfile,
    MarkRead,
    StashDraft,
    OpenChatMenu,
    ToggleInfo,
    GlobalSearch,
    MinimizeWindow,
    CloseWindow,
    CloseWindowF4,
    QuitApp,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct ShortcutBinding {
    /// The debug name of an `egui::Key`, kept as a string so preferences do not
    /// depend on egui's key enum implementing serde.
    pub key: String,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

impl ShortcutBinding {
    pub fn new(key: &str, ctrl: bool, alt: bool, shift: bool) -> Self {
        Self {
            key: key.to_owned(),
            ctrl,
            alt,
            shift,
        }
    }

    pub fn display_label(&self) -> String {
        let mut parts = Vec::with_capacity(4);
        if self.ctrl {
            parts.push("Ctrl".to_owned());
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        parts.push(display_key(&self.key));
        parts.join("+")
    }
}

impl ShortcutAction {
    pub const ALL: [Self; 29] = [
        Self::SavedMessages,
        Self::OpenPinnedChat1,
        Self::OpenPinnedChat2,
        Self::OpenPinnedChat3,
        Self::OpenPinnedChat4,
        Self::OpenPinnedChat5,
        Self::OpenPinnedChat6,
        Self::OpenPinnedChat7,
        Self::OpenPinnedChat8,
        Self::OpenArchivedChats,
        Self::PreviousChatAlt,
        Self::NextChatAlt,
        Self::PreviousChatPage,
        Self::NextChatPage,
        Self::FirstChat,
        Self::LastChat,
        Self::PreviousFolder,
        Self::NextFolder,
        Self::ShowContacts,
        Self::LockProfile,
        Self::MarkRead,
        Self::StashDraft,
        Self::OpenChatMenu,
        Self::ToggleInfo,
        Self::GlobalSearch,
        Self::MinimizeWindow,
        Self::CloseWindow,
        Self::CloseWindowF4,
        Self::QuitApp,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::SavedMessages => "Open Saved Messages",
            Self::OpenPinnedChat1 => "Open pinned chat 1",
            Self::OpenPinnedChat2 => "Open pinned chat 2",
            Self::OpenPinnedChat3 => "Open pinned chat 3",
            Self::OpenPinnedChat4 => "Open pinned chat 4",
            Self::OpenPinnedChat5 => "Open pinned chat 5",
            Self::OpenPinnedChat6 => "Open pinned chat 6",
            Self::OpenPinnedChat7 => "Open pinned chat 7",
            Self::OpenPinnedChat8 => "Open pinned chat 8",
            Self::OpenArchivedChats => "Open archived chats",
            Self::PreviousChatAlt => "Previous chat",
            Self::NextChatAlt => "Next chat",
            Self::PreviousChatPage => "Previous chat",
            Self::NextChatPage => "Next chat",
            Self::FirstChat => "Go to first conversation",
            Self::LastChat => "Go to last conversation",
            Self::PreviousFolder => "Previous folder",
            Self::NextFolder => "Next folder",
            Self::ShowContacts => "Show people and contacts",
            Self::LockProfile => "Lock the protected profile",
            Self::MarkRead => "Mark conversation as read",
            Self::StashDraft => "Save or restore draft",
            Self::OpenChatMenu => "Open conversation menu",
            Self::ToggleInfo => "Toggle the Info panel",
            Self::GlobalSearch => "Global search",
            Self::MinimizeWindow => "Minimize window",
            Self::CloseWindow => "Close window",
            Self::CloseWindowF4 => "Close window (alternate)",
            Self::QuitApp => "Quit Oxigram",
        }
    }

    pub fn default_binding(self) -> ShortcutBinding {
        use ShortcutAction as Action;
        match self {
            Action::SavedMessages => ShortcutBinding::new("Num0", true, false, false),
            Action::OpenPinnedChat1 => ShortcutBinding::new("Num1", true, false, false),
            Action::OpenPinnedChat2 => ShortcutBinding::new("Num2", true, false, false),
            Action::OpenPinnedChat3 => ShortcutBinding::new("Num3", true, false, false),
            Action::OpenPinnedChat4 => ShortcutBinding::new("Num4", true, false, false),
            Action::OpenPinnedChat5 => ShortcutBinding::new("Num5", true, false, false),
            Action::OpenPinnedChat6 => ShortcutBinding::new("Num6", true, false, false),
            Action::OpenPinnedChat7 => ShortcutBinding::new("Num7", true, false, false),
            Action::OpenPinnedChat8 => ShortcutBinding::new("Num8", true, false, false),
            Action::OpenArchivedChats => ShortcutBinding::new("Num9", true, false, false),
            Action::PreviousChatAlt => ShortcutBinding::new("ArrowUp", false, true, false),
            Action::NextChatAlt => ShortcutBinding::new("ArrowDown", false, true, false),
            Action::PreviousChatPage => ShortcutBinding::new("PageUp", true, false, false),
            Action::NextChatPage => ShortcutBinding::new("PageDown", true, false, false),
            Action::FirstChat => ShortcutBinding::new("Home", true, true, false),
            Action::LastChat => ShortcutBinding::new("End", true, true, false),
            Action::PreviousFolder => ShortcutBinding::new("ArrowUp", true, false, true),
            Action::NextFolder => ShortcutBinding::new("ArrowDown", true, false, true),
            Action::ShowContacts => ShortcutBinding::new("J", true, false, false),
            Action::LockProfile => ShortcutBinding::new("L", true, false, false),
            Action::MarkRead => ShortcutBinding::new("R", true, false, false),
            Action::StashDraft => ShortcutBinding::new("S", true, false, false),
            Action::OpenChatMenu => ShortcutBinding::new("Backslash", true, false, false),
            Action::ToggleInfo => ShortcutBinding::new("CloseBracket", true, false, false),
            Action::GlobalSearch => ShortcutBinding::new("F", true, false, false),
            Action::MinimizeWindow => ShortcutBinding::new("M", true, false, false),
            Action::CloseWindow => ShortcutBinding::new("W", true, false, false),
            Action::CloseWindowF4 => ShortcutBinding::new("F4", true, false, false),
            Action::QuitApp => ShortcutBinding::new("Q", true, false, false),
        }
    }
}

pub fn display_key(key: &str) -> String {
    match key {
        "Num0" => "0".to_owned(),
        "Num1" => "1".to_owned(),
        "Num2" => "2".to_owned(),
        "Num3" => "3".to_owned(),
        "Num4" => "4".to_owned(),
        "Num5" => "5".to_owned(),
        "Num6" => "6".to_owned(),
        "Num7" => "7".to_owned(),
        "Num8" => "8".to_owned(),
        "Num9" => "9".to_owned(),
        "ArrowUp" => "↑".to_owned(),
        "ArrowDown" => "↓".to_owned(),
        "ArrowLeft" => "←".to_owned(),
        "ArrowRight" => "→".to_owned(),
        "PageUp" => "PgUp".to_owned(),
        "PageDown" => "PgDn".to_owned(),
        "Backslash" | "IntlBackslash" => "\\".to_owned(),
        "CloseBracket" => "]".to_owned(),
        "OpenBracket" => "[".to_owned(),
        "Space" => "Space".to_owned(),
        "Enter" => "Enter".to_owned(),
        "Backspace" => "Backspace".to_owned(),
        "Delete" => "Delete".to_owned(),
        _ if key.starts_with('F') && key[1..].parse::<u8>().is_ok() => key.to_owned(),
        _ => key.to_owned(),
    }
}
