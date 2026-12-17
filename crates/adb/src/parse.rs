//! Pure parsers for adb's text output.
//!
//! No I/O happens here, which is what lets the tests below cover every case —
//! unauthorized devices, emulators, offline states — with no phone attached.

use orbit_core::DeviceStatus;

/// One line of `adb devices -l`, already split into the parts we care about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceLine {
    pub serial: String,
    pub status: DeviceStatus,
    /// The `model:` field adb prints with `-l`, when present. Unauthorized
    /// devices do not report one.
    pub model: Option<String>,
}

/// Parse the output of `adb devices -l`.
///
/// Real output looks like:
///
/// ```text
/// List of devices attached
/// 39021FDH200K3L         device product:husky model:Pixel_8_Pro device:husky transport_id:1
/// R3CN50ABCDE            unauthorized
/// emulator-5554          device product:sdk_gphone64_arm64 model:sdk_gphone64_arm64 transport_id:3
/// ```
pub fn parse_devices(stdout: &str) -> Vec<DeviceLine> {
    stdout
        .lines()
        // `filter_map` keeps only the lines that produce a Some — it filters
        // and transforms in one pass.
        .filter_map(|line| {
            let line = line.trim();

            // Skip the header, blank lines, and adb's occasional daemon chatter.
            if line.is_empty()
                || line.starts_with("List of devices")
                || line.starts_with('*')
                || line.starts_with("adb server")
                || line.starts_with("daemon")
            {
                return None;
            }

            // `split_whitespace` borrows from `line` rather than allocating.
            let mut parts = line.split_whitespace();
            let serial = parts.next()?;
            let state = parts.next()?;

            // The remaining `key:value` fields only appear with -l.
            let model = parts
                .find_map(|field| field.strip_prefix("model:"))
                // adb writes spaces as underscores in this field.
                .map(|model| model.replace('_', " "))
                .filter(|model| !model.is_empty());

            Some(DeviceLine { serial: serial.to_string(), status: DeviceStatus::from_adb_state(state), model })
        })
        .collect()
}

/// Parse a single `getprop` result: one line, possibly with a trailing CR.
///
/// Returns `None` for an empty value, because adb prints an empty line for a
/// property that does not exist rather than failing.
pub fn parse_getprop(stdout: &str) -> Option<String> {
    let value = stdout.trim();
    if value.is_empty() { None } else { Some(value.to_string()) }
}

/// Pull the battery percentage out of `dumpsys battery` output.
///
/// The relevant line looks like `  level: 87`. Other lines contain `level`
/// substrings in other contexts, so we match the key exactly after trimming.
pub fn parse_battery_level(stdout: &str) -> Option<u8> {
    stdout.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        if key.trim() != "level" {
            return None;
        }
        // `ok()` turns the Result from parse() into an Option so `?` applies.
        value.trim().parse::<u8>().ok()
    })
}

/// What one details query yields.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Details {
    /// The consumer-facing name, when the vendor sets one. Pixels and Samsungs
    /// usually do; an OPPO CPH2891 does not.
    pub marketname: Option<String>,
    /// e.g. "OPPO".
    pub manufacturer: Option<String>,
    /// The model code, e.g. "CPH2891".
    pub model: Option<String>,
    /// e.g. "16".
    pub os_version: Option<String>,
    pub battery: Option<u8>,
}

impl Details {
    /// The best human-readable name we can build.
    ///
    /// Priority: the vendor marketing name, else manufacturer + model
    /// ("OPPO CPH2891"), else the bare model. `None` leaves the caller to fall
    /// back to the serial.
    pub fn display_name(&self) -> Option<String> {
        if let Some(marketname) = &self.marketname {
            return Some(marketname.clone());
        }
        match (&self.manufacturer, &self.model) {
            (Some(make), Some(model)) => {
                // Avoid "Xiaomi Xiaomi 14" when the model already names the maker.
                if model.to_lowercase().starts_with(&make.to_lowercase()) {
                    Some(model.clone())
                } else {
                    Some(format!("{make} {model}"))
                }
            }
            (None, Some(model)) => Some(model.clone()),
            _ => None,
        }
    }
}

/// Split the combined details output into its sections.
///
/// We run one shell command per device instead of five separate adb calls,
/// using a marker line so the sections can be told apart.
pub fn parse_details(stdout: &str) -> Details {
    let mut sections = stdout.split(DETAIL_SEPARATOR);
    Details {
        marketname: sections.next().and_then(parse_getprop),
        manufacturer: sections.next().and_then(parse_getprop),
        model: sections.next().and_then(parse_getprop),
        os_version: sections.next().and_then(parse_getprop),
        battery: sections.next().and_then(parse_battery_level),
    }
}

/// Marker echoed between sections of the combined details command.
pub const DETAIL_SEPARATOR: &str = "---ORBIT---";

#[cfg(test)]
mod tests {
    use super::*;

    // Captured from a real `adb devices -l`. Keeping the exact spacing matters:
    // adb pads with spaces, not tabs, and a parser that assumes otherwise
    // breaks the first time it meets a real device.
    const REAL_OUTPUT: &str = "List of devices attached\n\
39021FDH200K3L         device product:husky model:Pixel_8_Pro device:husky transport_id:1\n\
R3CN50ABCDE            unauthorized\n\
emulator-5554          device product:sdk_gphone64_arm64 model:sdk_gphone64_arm64 device:emu64a transport_id:3\n\
192.168.1.5:5555       offline\n";

    #[test]
    fn parses_every_device_on_the_list() {
        let devices = parse_devices(REAL_OUTPUT);
        assert_eq!(devices.len(), 4);
    }

    #[test]
    fn header_is_not_treated_as_a_device() {
        let devices = parse_devices(REAL_OUTPUT);
        assert!(!devices.iter().any(|d| d.serial.starts_with("List")));
    }

    #[test]
    fn reads_serial_status_and_model() {
        let devices = parse_devices(REAL_OUTPUT);
        assert_eq!(devices[0].serial, "39021FDH200K3L");
        assert_eq!(devices[0].status, DeviceStatus::Online);
        // adb writes the model with underscores; we turn them back into spaces.
        assert_eq!(devices[0].model.as_deref(), Some("Pixel 8 Pro"));
    }

    #[test]
    fn unauthorized_device_has_no_model() {
        let devices = parse_devices(REAL_OUTPUT);
        assert_eq!(devices[1].status, DeviceStatus::Unauthorized);
        assert_eq!(devices[1].model, None);
    }

    #[test]
    fn offline_and_emulator_are_recognised() {
        let devices = parse_devices(REAL_OUTPUT);
        assert_eq!(devices[2].serial, "emulator-5554");
        assert_eq!(devices[2].status, DeviceStatus::Online);
        assert_eq!(devices[3].status, DeviceStatus::Offline);
    }

    #[test]
    fn empty_list_is_not_an_error() {
        // This is the exact output with nothing plugged in.
        assert!(parse_devices("List of devices attached\n\n").is_empty());
        assert!(parse_devices("").is_empty());
    }

    #[test]
    fn daemon_startup_chatter_is_ignored() {
        let noisy = "* daemon not running; starting now at tcp:5037\n\
* daemon started successfully\n\
List of devices attached\n\
39021FDH200K3L	device\n";
        let devices = parse_devices(noisy);
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].serial, "39021FDH200K3L");
    }

    #[test]
    fn devices_without_the_l_flag_still_parse() {
        let plain = "List of devices attached\n39021FDH200K3L\tdevice\n";
        let devices = parse_devices(plain);
        assert_eq!(devices[0].status, DeviceStatus::Online);
        assert_eq!(devices[0].model, None);
    }

    #[test]
    fn battery_level_is_found_among_other_lines() {
        let dumpsys = "Current Battery Service state:\n  \
AC powered: false\n  USB powered: true\n  \
status: 2\n  health: 2\n  present: true\n  \
level: 87\n  scale: 100\n";
        assert_eq!(parse_battery_level(dumpsys), Some(87));
    }

    #[test]
    fn battery_ignores_other_keys_containing_level() {
        let dumpsys = "  charge_counter: 3000\n  max_charging_level: 100\n  level: 42\n";
        assert_eq!(parse_battery_level(dumpsys), Some(42));
    }

    #[test]
    fn missing_battery_level_is_none() {
        assert_eq!(parse_battery_level("Current Battery Service state:\n"), None);
    }

    #[test]
    fn getprop_trims_and_rejects_empty() {
        assert_eq!(parse_getprop("Pixel 8 Pro\r\n").as_deref(), Some("Pixel 8 Pro"));
        assert_eq!(parse_getprop("\n"), None);
    }

    #[test]
    fn details_split_into_sections() {
        // Shaped exactly like the real output from an OPPO CPH2891: the
        // marketname section is empty because the vendor sets no such prop.
        let combined =
            format!("\n{sep}\nOPPO\n{sep}\nCPH2891\n{sep}\n16\n{sep}\n  level: 93\n", sep = DETAIL_SEPARATOR);
        let details = parse_details(&combined);
        assert_eq!(details.marketname, None);
        assert_eq!(details.manufacturer.as_deref(), Some("OPPO"));
        assert_eq!(details.model.as_deref(), Some("CPH2891"));
        assert_eq!(details.os_version.as_deref(), Some("16"));
        assert_eq!(details.battery, Some(93));
    }

    #[test]
    fn display_name_prefers_the_vendor_marketing_name() {
        let details = Details {
            marketname: Some("Pixel 8 Pro".to_string()),
            manufacturer: Some("Google".to_string()),
            model: Some("GC3VE".to_string()),
            ..Default::default()
        };
        assert_eq!(details.display_name().as_deref(), Some("Pixel 8 Pro"));
    }

    #[test]
    fn display_name_falls_back_to_manufacturer_and_model() {
        let details = Details {
            manufacturer: Some("OPPO".to_string()),
            model: Some("CPH2891".to_string()),
            ..Default::default()
        };
        assert_eq!(details.display_name().as_deref(), Some("OPPO CPH2891"));
    }

    #[test]
    fn display_name_does_not_repeat_the_manufacturer() {
        let details = Details {
            manufacturer: Some("Xiaomi".to_string()),
            model: Some("Xiaomi 14".to_string()),
            ..Default::default()
        };
        assert_eq!(details.display_name().as_deref(), Some("Xiaomi 14"));
    }

    #[test]
    fn details_survive_a_device_that_answers_nothing() {
        let details = parse_details("");
        assert_eq!(details, Details::default());
        assert_eq!(details.display_name(), None);
    }
}
