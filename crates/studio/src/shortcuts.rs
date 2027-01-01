//! The keys that work everywhere in the window. The settings page lists this same table, so it
//! shows what really works.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Overview,
    Tests,
    Devices,
    Results,
    Settings,
    Search,
    Sidebar,
    BottomPanel,
    Properties,
    SideBySide,
    OwnWindow,
    NewFlow,
    OpenFlow,
    Save,
    RunTest,
    RunAll,
    RunStep,
    RunFromStep,
    Stop,
    Interact,
    Inspect,
    Record,
    Back,
    Home,
    Enter,
    TypeText,
    HideKeyboard,
    ReadScreen,
    Rotate,
    Screenshot,
    PageScreenshot,
    Video,
    FindDevices,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Window,
    Flow,
    Device,
}

impl Group {
    pub const ALL: [Group; 3] = [Group::Window, Group::Flow, Group::Device];

    pub fn title(self) -> &'static str {
        match self {
            Group::Window => "Window",
            Group::Flow => "Flow",
            Group::Device => "Device",
        }
    }
}

/// A key pressed together with ⌘ (Ctrl on Windows and Linux).
#[derive(Debug, Clone, Copy)]
pub struct Shortcut {
    pub command: Command,
    pub group: Group,
    pub what: &'static str,
    key: &'static str,
    shift: bool,
    alt: bool,
}

const fn plain(command: Command, group: Group, what: &'static str, key: &'static str) -> Shortcut {
    Shortcut { command, group, what, key, shift: false, alt: false }
}

const fn shift(command: Command, group: Group, what: &'static str, key: &'static str) -> Shortcut {
    Shortcut { command, group, what, key, shift: true, alt: false }
}

const fn alt(command: Command, group: Group, what: &'static str, key: &'static str) -> Shortcut {
    Shortcut { command, group, what, key, shift: false, alt: true }
}

pub const ALL: &[Shortcut] = &[
    plain(Command::Overview, Group::Window, "Overview", "1"),
    plain(Command::Tests, Group::Window, "Tests", "2"),
    plain(Command::Devices, Group::Window, "Devices", "3"),
    plain(Command::Results, Group::Window, "Analytics", "7"),
    plain(Command::Settings, Group::Window, "Settings", ","),
    plain(Command::Search, Group::Window, "Search flows", "p"),
    plain(Command::Sidebar, Group::Window, "Fold the sidebar", "b"),
    plain(Command::BottomPanel, Group::Window, "Fold the bottom panel", "j"),
    alt(Command::Properties, Group::Window, "Show or hide the Inspector", "b"),
    shift(Command::SideBySide, Group::Window, "All devices side by side", "g"),
    shift(Command::OwnWindow, Group::Window, "Device in its own window", "o"),
    plain(Command::NewFlow, Group::Flow, "New flow", "n"),
    plain(Command::OpenFlow, Group::Flow, "Open a flow", "o"),
    plain(Command::Save, Group::Flow, "Save", "s"),
    plain(Command::RunTest, Group::Flow, "Run Test", "r"),
    alt(Command::RunAll, Group::Flow, "Run on all devices", "r"),
    plain(Command::RunStep, Group::Flow, "Run the selected step", "e"),
    shift(Command::RunFromStep, Group::Flow, "Run from the selected step", "r"),
    plain(Command::Stop, Group::Flow, "Stop the run", "."),
    plain(Command::Interact, Group::Device, "Interact: use the device", "4"),
    plain(Command::Inspect, Group::Device, "Inspect: see an element's details", "5"),
    plain(Command::Record, Group::Device, "Record: actions become steps", "6"),
    shift(Command::Back, Group::Device, "Back", "b"),
    shift(Command::Home, Group::Device, "Home", "h"),
    shift(Command::Enter, Group::Device, "Enter", "e"),
    shift(Command::TypeText, Group::Device, "Type text on the device", "t"),
    shift(Command::HideKeyboard, Group::Device, "Hide the keyboard", "y"),
    shift(Command::ReadScreen, Group::Device, "Read the screen again", "u"),
    shift(Command::Rotate, Group::Device, "Turn the screen", "l"),
    shift(Command::Screenshot, Group::Device, "Screenshot of the screen", "s"),
    alt(Command::PageScreenshot, Group::Device, "Screenshot of the whole page", "s"),
    shift(Command::Video, Group::Device, "Start or save a video", "m"),
    shift(Command::FindDevices, Group::Device, "Refresh devices", "f"),
];

/// What these keys do; ⌘ or Ctrl is held already.
pub fn find(key: &str, shift: bool, alt: bool) -> Option<Shortcut> {
    ALL.iter().find(|s| s.key == key && s.shift == shift && s.alt == alt).copied()
}

impl Shortcut {
    /// As this computer's keyboard names them.
    pub fn keys(&self, mac: bool) -> String {
        let key = self.key.to_uppercase();
        let (shift, alt) = match (mac, self.shift, self.alt) {
            (true, s, a) => (if s { "⇧" } else { "" }, if a { "⌥" } else { "" }),
            (false, s, a) => (if s { "Shift+" } else { "" }, if a { "Alt+" } else { "" }),
        };
        if mac { format!("{alt}{shift}⌘{key}") } else { format!("Ctrl+{alt}{shift}{key}") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_keys_do_two_things() {
        // With ⌘ in the editor, and quit: (key, shift).
        let taken = [
            ("a", false),
            ("c", false),
            ("v", false),
            ("x", false),
            ("z", false),
            ("z", true),
            ("y", false),
            ("/", false),
            ("d", true),
            ("k", true),
            ("q", false),
        ];
        for s in ALL {
            assert_eq!(find(s.key, s.shift, s.alt).map(|f| f.command), Some(s.command), "{s:?} is hidden");
            assert!(s.alt || !taken.contains(&(s.key, s.shift)), "{s:?} is the editor's");
        }
        assert!(find("b", true, true).is_none());
    }

    #[test]
    fn keys_are_named_as_on_the_keyboard() {
        let keys = |key, shift, alt, mac| find(key, shift, alt).map(|s| s.keys(mac)).unwrap_or_default();
        assert_eq!(keys("s", true, false, true), "⇧⌘S");
        assert_eq!(keys("s", true, false, false), "Ctrl+Shift+S");
        assert_eq!(keys("b", false, true, true), "⌥⌘B");
        assert_eq!(keys("b", false, true, false), "Ctrl+Alt+B");
    }
}
