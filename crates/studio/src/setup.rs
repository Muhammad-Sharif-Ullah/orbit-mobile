//! Getting a device ready, in plain words: the setup checklist for real iPhones, iPads and
//! Android phones (the desktop app and `orbit doctor` show the same one), and short guides for
//! other problems with a known fix.

use orbit_core::{DeviceInfo, DeviceStatus, Platform};
pub use orbit_ios::{DevTeam, SetupFacts, TeamState, development_teams, save_team, setup_facts};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepState {
    Done,
    /// The one to do now.
    Current,
    Later,
}

/// What the current step offers besides its explanation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepAction {
    /// The fix is a tap in the device's Settings app: offer to open it there.
    OpenSettings,
    /// A button per team (the choice is remembered).
    ChooseTeam(Vec<DevTeam>),
    /// Orbit is working; nothing to do but wait.
    Wait,
}

/// One line of the checklist. Only the current step has help, an action or an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupStep {
    pub title: String,
    pub state: StepState,
    pub help: Vec<String>,
    pub action: Option<StepAction>,
    /// Why the current step failed, when it did.
    pub error: Option<String>,
}

/// The step to do now; `None` when the device is ready.
pub fn current(steps: &[SetupStep]) -> Option<&SetupStep> {
    steps.iter().find(|s| s.state == StepState::Current)
}

/// The number of the step to do now, from 0; the number of steps when the device is ready.
pub fn position(steps: &[SetupStep]) -> usize {
    steps.iter().position(|s| s.state == StepState::Current).unwrap_or(steps.len())
}

/// The steps that need the helper (install, trust) start here: before them, trying to read an
/// iPhone's or iPad's screen can only fail.
const HELPER_STEP: usize = 4;
/// The steps the device list knows about (connected, Developer Mode) end before this one.
const TEAM_STEP: usize = 3;

/// Whether trying to read the screen makes sense at this point of the checklist.
pub fn can_read_screen(info: &DeviceInfo, steps: &[SetupStep]) -> bool {
    position(steps) >= if info.platform == Platform::Ios { HELPER_STEP } else { steps.len() }
}

/// Whether the device list should now report the device as online.
pub fn is_online_by(info: &DeviceInfo, steps: &[SetupStep]) -> bool {
    position(steps) >= if info.platform == Platform::Ios { TEAM_STEP } else { steps.len() }
}

/// Whether to show the checklist in place of the screen: for a real device that is not online,
/// and for a real iPhone or iPad until the helper has `answered`.
pub fn needs_checklist(info: &DeviceInfo, answered: bool) -> bool {
    !info.is_emulator && (!info.status.is_online() || (info.platform == Platform::Ios && !answered))
}

/// The state of a device in lists.
pub fn status_label(info: &DeviceInfo) -> &'static str {
    match (&info.status, info.platform) {
        (DeviceStatus::Online, _) => "Connected",
        (DeviceStatus::Offline, Platform::Ios) => "Not connected",
        (DeviceStatus::Offline, Platform::Android) => "Not responding",
        _ => "Needs setup",
    }
}

/// Steps from (title, done) pairs: the first one not done is current, the rest come later.
fn checklist(titles: &[(&str, bool)]) -> Vec<SetupStep> {
    let now = titles.iter().position(|(_, done)| !done).unwrap_or(titles.len());
    titles
        .iter()
        .enumerate()
        .map(|(i, (title, _))| SetupStep {
            title: (*title).to_string(),
            state: match i.cmp(&now) {
                std::cmp::Ordering::Less => StepState::Done,
                std::cmp::Ordering::Equal => StepState::Current,
                std::cmp::Ordering::Greater => StepState::Later,
            },
            help: Vec::new(),
            action: None,
            error: None,
        })
        .collect()
}

/// The checklist of a real iPhone or iPad. `helper_answered`: the helper has run on it, the only
/// proof that the device trusts the developer. `last_error`: why the helper did not start.
pub fn ios_steps(facts: &SetupFacts, helper_answered: bool, last_error: Option<&str>) -> Vec<SetupStep> {
    let team_chosen = matches!(facts.team, TeamState::Chosen(_));
    let mut steps = checklist(&[
        // The facts come from Xcode's tools, so Xcode works.
        ("Xcode is ready", true),
        ("Connected and paired", facts.paired && facts.connected),
        ("Developer Mode on", facts.developer_mode),
        ("Choose who signs Orbit's helper", team_chosen),
        ("Install the helper (about a minute)", facts.helper_built),
        ("Trust the developer on the device", helper_answered),
    ]);
    let Some(i) = steps.iter().position(|s| s.state == StepState::Current) else { return steps };
    let not_trusted = last_error.is_some_and(|e| e.contains(orbit_ios::NOT_TRUSTED));
    let (help, action): (&[&str], Option<StepAction>) = match i {
        1 => (
            &[
                "Connect the device with a cable and unlock it.",
                "If it asks \"Trust This Computer?\", tap Trust and enter the passcode.",
            ],
            None,
        ),
        2 => (
            &[
                "On the device, open Settings → Privacy & Security → Developer Mode and turn it on; the device restarts.",
                "Unlock it and confirm Turn On. Orbit notices by itself.",
            ],
            Some(StepAction::OpenSettings),
        ),
        3 => match &facts.team {
            TeamState::Several(teams) => (
                &[
                    "Orbit runs a small helper app on the device, signed by one of your Apple development teams.",
                    "Pick the team. A personal team is fine; Orbit remembers the choice (the CLI uses it too).",
                ],
                Some(StepAction::ChooseTeam(teams.clone())),
            ),
            _ => (
                &[
                    "Open Xcode → Settings → Accounts and add your Apple ID (a free account works).",
                    "Select the account, then Manage Certificates → + → Apple Development.",
                ],
                None,
            ),
        },
        4 if last_error.is_some() && facts.teams.len() > 1 => (
            &["The helper could not be built. If this team may not add devices, pick another team."],
            Some(StepAction::ChooseTeam(facts.teams.clone())),
        ),
        4 => (
            &["Orbit builds the helper and installs it. Keep the device connected and unlocked."],
            Some(StepAction::Wait),
        ),
        _ if not_trusted => (
            &[
                "On the device, open Settings → General → VPN & Device Management.",
                "Tap your Apple Development account, then Trust. Orbit retries by itself.",
            ],
            Some(StepAction::OpenSettings),
        ),
        _ => (
            &["Orbit is starting the helper. If the device refuses it, the steps to trust it appear here."],
            Some(StepAction::Wait),
        ),
    };
    let step = &mut steps[i];
    step.help = help.iter().map(|h| (*h).to_string()).collect();
    step.action = action;
    // The helper is tried only once everything before it is done: its errors belong to the
    // last two steps. The trust error is already explained by the help.
    if i >= HELPER_STEP && !not_trusted {
        step.error = last_error.map(str::to_string);
    }
    steps
}

/// The checklist of a real Android phone, from what adb says about it.
pub fn android_steps(status: &DeviceStatus) -> Vec<SetupStep> {
    let connected = matches!(status, DeviceStatus::Online | DeviceStatus::Unauthorized);
    let mut steps = checklist(&[("Connected", connected), ("USB debugging allowed", status.is_online())]);
    if let Some(i) = steps.iter().position(|s| s.state == StepState::Current) {
        steps[i].help = if i == 0 {
            vec![
                "The phone is seen but does not answer: reconnect the cable and unlock the phone.".into(),
                "Still stuck? Run `adb kill-server`, then press Retry.".into(),
            ]
        } else {
            vec![
                "Unlock the phone. It asks \"Allow USB debugging?\": tick Always allow, then tap Allow.".into(),
                "No question on the screen? Reconnect the cable.".into(),
            ]
        };
    }
    steps
}

/// How to connect one kind of device to this computer, before Orbit can see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectGuide {
    pub title: &'static str,
    /// False: it cannot be used on this computer; the steps say what to do instead.
    pub works: bool,
    pub steps: &'static [&'static str],
}

/// The guides for a computer running `os` (as in `std::env::consts::OS`).
pub fn connect_guides(os: &str) -> Vec<ConnectGuide> {
    let android: &[&str] = match os {
        "windows" => &[
            "Install adb, Google's tool for Android: open Terminal and run `winget install Google.PlatformTools`, then start Orbit again.",
            "On the phone, open Settings › About phone and tap Build number 7 times.",
            "Open Settings › System › Developer options and turn on USB debugging.",
            "Connect the cable and unlock the phone. When it asks \"Allow USB debugging?\", tap Allow.",
            "Press Refresh Devices. Not listed? Install the USB driver of the phone's maker.",
        ],
        "macos" => &[
            "Install adb, Google's tool for Android: open Terminal and run `brew install android-platform-tools` (not needed with Android Studio).",
            "On the phone, open Settings › About phone and tap Build number 7 times.",
            "Open Settings › System › Developer options and turn on USB debugging.",
            "Connect the cable and unlock the phone. When it asks \"Allow USB debugging?\", tap Allow.",
            "Press Refresh Devices.",
        ],
        _ => &[
            "Install adb, Google's tool for Android, with your package manager (Debian and Ubuntu: `sudo apt install adb`).",
            "On the phone, open Settings › About phone and tap Build number 7 times.",
            "Open Settings › System › Developer options and turn on USB debugging.",
            "Connect the cable and unlock the phone. When it asks \"Allow USB debugging?\", tap Allow.",
            "Press Refresh Devices.",
        ],
    };
    let mut guides = vec![ConnectGuide { title: "Android phone or tablet", works: true, steps: android }];
    if os == "macos" {
        guides.insert(
            0,
            ConnectGuide {
                title: "iPhone or iPad",
                works: true,
                steps: &[
                    "Install Xcode from the App Store and open it once.",
                    "Connect the iPhone or iPad with a cable and unlock it.",
                    "When it asks \"Trust This Computer?\", tap Trust and enter its passcode.",
                    "Press Refresh Devices and choose the device. Orbit then shows the steps that are left, one at a time.",
                ],
            },
        );
        guides.push(ConnectGuide {
            title: "iPhone or iPad simulator",
            works: true,
            steps: &["In Xcode, choose Open Developer Tool › Simulator and start a device.", "Press Refresh Devices."],
        });
    } else {
        guides.push(ConnectGuide {
            title: "iPhone or iPad",
            works: false,
            steps: &[
                "Orbit cannot use an iPhone or iPad on this computer yet, even when its files are shown: use a Mac with Xcode for now.",
            ],
        });
    }
    guides.push(ConnectGuide {
        title: "Android emulator",
        works: true,
        steps: &["In Android Studio, open Device Manager and start a device.", "Press Refresh Devices."],
    });
    guides
}

/// What the desktop shows when a device that is set up cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetupGuide {
    pub title: String,
    pub steps: Vec<String>,
    /// The original error, shown small under the steps.
    pub detail: String,
}

/// Opens Settings on a real iOS device (for the trust and Developer Mode guides).
pub async fn open_device_settings(udid: &str) -> Result<(), String> {
    orbit_ios::open_settings(udid).await.map_err(|e| e.to_string())
}

/// Whether this error of a device says that it is no longer connected.
pub fn gone(error: &str) -> bool {
    error.starts_with("device ") && error.contains(" disconnected: ")
}

/// A guide for errors with a known fix outside the setup checklist; `None` for the rest (they
/// are shown as they are).
pub fn guide(error: &str) -> Option<SetupGuide> {
    if gone(error) {
        return Some(SetupGuide {
            title: "This device is not connected".into(),
            steps: vec![
                "A phone or tablet: check its cable and unlock it. On Android, USB debugging must be on.".into(),
                "A simulator or emulator: start it again on the Devices page.".into(),
                "Orbit looks for it again every few seconds. Retry looks now.".into(),
            ],
            detail: error.to_string(),
        });
    }
    error.to_lowercase().contains("another tool").then(|| SetupGuide {
        title: "Another tool is using this device".into(),
        steps: vec![
            "Android lets only one automation tool read the screen at a time.".into(),
            "Close other Orbit windows, Appium, Maestro or Android Studio's Layout Inspector.".into(),
            "Press Retry here.".into(),
        ],
        detail: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_computer_gets_the_steps_that_work_on_it() {
        let iphone = |os| connect_guides(os).into_iter().find(|g| g.title == "iPhone or iPad").unwrap();
        assert!(iphone("macos").works && iphone("macos").steps.iter().any(|s| s.contains("Trust")));
        for os in ["windows", "linux"] {
            assert!(!iphone(os).works);
            assert!(connect_guides(os).iter().all(|g| !g.title.contains("simulator")), "{os}");
        }
        assert!(connect_guides("windows")[0].steps[0].contains("winget"));
    }

    const BUSY: &str = "uiautomator dump failed 3 times with no output: another tool is using this device";

    fn team(id: &str) -> DevTeam {
        DevTeam { id: id.into(), organization: format!("Org {id}") }
    }

    fn ready() -> SetupFacts {
        SetupFacts {
            paired: true,
            connected: true,
            developer_mode: true,
            team: TeamState::Chosen("TEAMA00001".into()),
            helper_built: true,
            teams: Vec::new(),
        }
    }

    fn states(steps: &[SetupStep]) -> Vec<StepState> {
        steps.iter().map(|s| s.state).collect()
    }

    #[test]
    fn only_other_problems_use_the_guide() {
        assert!(guide(BUSY).is_some_and(|g| g.detail == BUSY));
        assert_eq!(guide("element not found"), None);
        assert_eq!(guide(orbit_ios::NOT_TRUSTED), None, "the checklist shows this");
    }

    #[test]
    fn a_device_that_left_gets_steps_and_not_a_bare_error() {
        let left = orbit_driver::DriverError::Disconnected {
            device: orbit_core::DeviceId::new("serial-1"),
            detail: "adb no longer lists it".into(),
        }
        .to_string();
        assert!(gone(&left), "{left}");
        let g = guide(&left).unwrap();
        assert_eq!(g.title, "This device is not connected");
        assert_eq!(g.detail, left);
        assert!(!gone(BUSY) && !gone("element \"disconnected\" not found"));
    }

    #[test]
    fn exactly_one_step_is_current_until_ready() {
        let teams = [
            TeamState::Chosen("TEAMA00001".into()),
            TeamState::Several(vec![team("TEAMA00001"), team("TEAMB00002")]),
            TeamState::Missing,
        ];
        for bits in 0..32u8 {
            for t in &teams {
                let facts = SetupFacts {
                    paired: bits & 1 != 0,
                    connected: bits & 2 != 0,
                    developer_mode: bits & 4 != 0,
                    team: t.clone(),
                    helper_built: bits & 8 != 0,
                    teams: Vec::new(),
                };
                let answered = bits & 16 != 0;
                let steps = ios_steps(&facts, answered, None);
                let all_good = facts == ready() && answered;
                let at = steps.iter().position(|s| s.state == StepState::Current);
                assert_eq!(at.is_none(), all_good, "{facts:?} {answered}");
                let at = at.unwrap_or(steps.len());
                assert!(steps[..at].iter().all(|s| s.state == StepState::Done));
                assert!(steps.iter().skip(at + 1).all(|s| s.state == StepState::Later));
            }
        }
    }

    #[test]
    fn the_first_missing_fact_is_the_current_step() {
        let title = |f: SetupFacts| current(&ios_steps(&f, false, None)).map(|s| s.title.clone()).unwrap_or_default();
        assert_eq!(title(SetupFacts { connected: false, ..ready() }), "Connected and paired");
        assert_eq!(title(SetupFacts { developer_mode: false, ..ready() }), "Developer Mode on");
        assert_eq!(title(SetupFacts { team: TeamState::Missing, ..ready() }), "Choose who signs Orbit's helper");
        assert_eq!(title(SetupFacts { helper_built: false, ..ready() }), "Install the helper (about a minute)");
    }

    #[test]
    fn trust_is_never_guessed() {
        let steps = ios_steps(&ready(), false, None);
        let last = steps.last().unwrap();
        assert_eq!((last.title.as_str(), last.state), ("Trust the developer on the device", StepState::Current));
        assert_eq!(last.action, Some(StepAction::Wait), "nothing to tap until iOS refuses the helper");
    }

    #[test]
    fn not_trusted_offers_settings() {
        let e = format!("helper failed: {}: on the device open Settings", orbit_ios::NOT_TRUSTED);
        let steps = ios_steps(&ready(), false, Some(&e));
        let now = current(&steps).unwrap();
        assert_eq!(now.action, Some(StepAction::OpenSettings));
        assert!(now.help.iter().any(|h| h.contains("VPN & Device Management")), "{now:?}");
    }

    #[test]
    fn other_errors_stay_on_the_current_step() {
        let before = states(&ios_steps(&ready(), false, None));
        let steps = ios_steps(&ready(), false, Some("the device is locked"));
        assert_eq!(states(&steps), before, "no tick is lost");
        assert_eq!(current(&steps).unwrap().error.as_deref(), Some("the device is locked"));
        // An error from the helper says nothing about a step before it.
        let off = SetupFacts { developer_mode: false, ..ready() };
        assert_eq!(current(&ios_steps(&off, false, Some("old error"))).unwrap().error, None);
    }

    #[test]
    fn several_teams_offer_a_choice() {
        let both = vec![team("TEAMA00001"), team("TEAMB00002")];
        let steps = ios_steps(&SetupFacts { team: TeamState::Several(both.clone()), ..ready() }, false, None);
        assert_eq!(current(&steps).unwrap().action, Some(StepAction::ChooseTeam(both)));
        let steps = ios_steps(&SetupFacts { team: TeamState::Missing, ..ready() }, false, None);
        assert!(current(&steps).unwrap().help.iter().any(|h| h.contains("Xcode → Settings → Accounts")));
    }

    #[test]
    fn only_real_devices_get_a_checklist() {
        use orbit_core::DeviceId;
        let info = |p, s| DeviceInfo::bare(DeviceId::new("d"), p, s);
        assert!(needs_checklist(&info(Platform::Ios, DeviceStatus::Online), false), "trust is still open");
        assert!(!needs_checklist(&info(Platform::Ios, DeviceStatus::Online), true));
        assert!(needs_checklist(&info(Platform::Ios, DeviceStatus::Offline), true), "unplugged since");
        assert!(needs_checklist(&info(Platform::Android, DeviceStatus::Unauthorized), false));
        assert!(!needs_checklist(&info(Platform::Android, DeviceStatus::Online), false));
        let mut sim = info(Platform::Ios, DeviceStatus::Online);
        sim.is_emulator = true;
        assert!(!needs_checklist(&sim, false));
        assert_eq!(status_label(&info(Platform::Ios, DeviceStatus::Offline)), "Not connected");
        assert_eq!(status_label(&info(Platform::Ios, DeviceStatus::Other("needs setup".into()))), "Needs setup");
        assert_eq!(status_label(&info(Platform::Android, DeviceStatus::Unauthorized)), "Needs setup");
        assert_eq!(status_label(&info(Platform::Android, DeviceStatus::Online)), "Connected");
    }

    #[test]
    fn a_wrong_team_can_be_changed_when_the_build_fails() {
        let teams = vec![team("TEAMA00001"), team("TEAMB00002")];
        let facts = SetupFacts { helper_built: false, teams: teams.clone(), ..ready() };
        let failed = ios_steps(&facts, false, Some("no permission to register devices"));
        let now = current(&failed).unwrap();
        assert_eq!(now.action, Some(StepAction::ChooseTeam(teams)));
        assert!(now.help.iter().any(|h| h.contains("another team")), "{now:?}");
        assert_eq!(current(&ios_steps(&facts, false, None)).unwrap().action, Some(StepAction::Wait));
        let only = SetupFacts { teams: vec![team("TEAMA00001")], ..facts };
        assert_eq!(current(&ios_steps(&only, false, Some("x"))).unwrap().action, Some(StepAction::Wait));
    }

    #[test]
    fn android_unauthorized() {
        let steps = android_steps(&DeviceStatus::Unauthorized);
        let now = current(&steps).unwrap();
        assert_eq!(now.title, "USB debugging allowed");
        assert!(now.help.iter().any(|h| h.contains("Allow USB debugging?")));
        assert_eq!(current(&android_steps(&DeviceStatus::Offline)).unwrap().title, "Connected");
        assert_eq!(current(&android_steps(&DeviceStatus::Online)), None);
    }
}
