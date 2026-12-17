//! What a real iPhone or iPad still needs, for `orbit doctor`, `orbit devices` and `-d`.

use orbit_ios::{Device, Target};
use orbit_studio::setup::{SetupFacts, SetupStep, StepState, TeamState, current, ios_steps, position, setup_facts};

/// The step "Connected and paired".
const CONNECT: usize = 1;
/// From this step on (install the helper, trust the developer) the first run does the work.
const FIRST_RUN: usize = 4;

/// The checklist of a real device as `orbit doctor` prints it, and whether it is a problem to
/// fix now. A device that is not plugged in, or only waits for its first run, is not one.
pub fn report(name: &str, steps: &[SetupStep]) -> (Vec<String>, bool) {
    let at = position(steps);
    if at == CONNECT {
        return (vec![format!("{name}: not connected (connect it with a cable and unlock it to use it)")], false);
    }
    let mut lines = vec![format!("{name}:")];
    for step in steps {
        let mark = match step.state {
            StepState::Done => "✓",
            StepState::Current if at < FIRST_RUN => "✗",
            _ => "·",
        };
        lines.push(format!("  {mark} {}", step.title));
        if step.state == StepState::Current {
            if at < FIRST_RUN {
                lines.push(format!("      fix: {}", step.help.join(" ")));
            } else {
                lines.push(
                    "      checked on the first run: Orbit says what to do if the device refuses the helper".into(),
                );
            }
        }
    }
    (lines, at < FIRST_RUN)
}

/// Why a device that was named with `-d` cannot be used, and what to do.
fn not_ready(name: &str, steps: &[SetupStep]) -> String {
    match current(steps) {
        Some(step) => {
            format!("{name} is not ready: {}. {} (`orbit doctor` shows every step)", step.title, step.help.join(" "))
        }
        None => format!("{name} was not ready a moment ago: run the command again"),
    }
}

/// The checklist of `device` now; without Xcode's answer, what the listing said.
pub async fn steps(device: &Device) -> Vec<SetupStep> {
    let facts = setup_facts(&device.udid).await.unwrap_or(SetupFacts {
        paired: device.paired,
        connected: device.connected,
        developer_mode: device.developer_mode,
        team: TeamState::Missing,
        helper_built: false,
        teams: Vec::new(),
    });
    ios_steps(&facts, false, None)
}

/// Real devices that are listed but cannot be driven yet.
pub async fn unready() -> Vec<Device> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    orbit_ios::list_devices().await.unwrap_or_default().into_iter().filter(|d| !d.ready()).collect()
}

/// When `wanted` (UDID or name) is a real device that is not ready: why, and what to do.
pub async fn why_not_ready(wanted: &str) -> Option<String> {
    let targets: Vec<Target> = unready().await.into_iter().map(Target::from).collect();
    match orbit_ios::find_target(&targets, wanted)? {
        Target::Device(d) => Some(not_ready(&d.name, &steps(d).await)),
        Target::Simulator(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> SetupFacts {
        SetupFacts {
            paired: true,
            connected: true,
            developer_mode: true,
            team: TeamState::Chosen("TEAMA00001".into()),
            helper_built: true,
            teams: Vec::new(),
        }
    }

    #[test]
    fn developer_mode_off_is_a_problem_with_a_fix() {
        let (lines, problem) =
            report("Test Phone", &ios_steps(&SetupFacts { developer_mode: false, ..facts() }, false, None));
        assert!(problem);
        let text = lines.join("\n");
        assert!(text.contains("Test Phone"), "{text}");
        assert!(text.contains("✓ Connected and paired") && text.contains("✗ Developer Mode on"), "{text}");
        assert!(text.contains("fix: On the device, open Settings"), "{text}");
    }

    #[test]
    fn a_device_left_at_home_is_only_a_note() {
        let (lines, problem) =
            report("Test iPad", &ios_steps(&SetupFacts { connected: false, ..facts() }, false, None));
        assert!(!problem);
        assert_eq!(lines, vec!["Test iPad: not connected (connect it with a cable and unlock it to use it)"]);
    }

    #[test]
    fn what_the_first_run_does_is_no_problem() {
        for helper_built in [true, false] {
            let (lines, problem) =
                report("Test iPad", &ios_steps(&SetupFacts { helper_built, ..facts() }, false, None));
            assert!(!problem);
            assert!(lines.join("\n").contains("checked on the first run"), "{lines:?}");
        }
    }

    #[test]
    fn the_reason_names_the_device_and_the_step() {
        let steps = ios_steps(&SetupFacts { team: TeamState::Missing, ..facts() }, false, None);
        let why = not_ready("Test Phone", &steps);
        assert!(why.starts_with("Test Phone is not ready: Choose who signs Orbit's helper."), "{why}");
        assert!(why.contains("Accounts") && why.contains("orbit doctor"), "{why}");
    }
}
