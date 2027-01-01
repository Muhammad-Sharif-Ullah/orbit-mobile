//! Finding a device by the name or id a person wrote.

use super::{Known, PowerError};

/// The devices behind `wanted` (names or ids), in that order, each once.
///
/// `start`: devices that are off are to be started. Without it a name means the one that is on,
/// when only one of that name is.
pub fn choose(known: &[Known], wanted: &[String], start: bool) -> Result<Vec<Known>, PowerError> {
    let mut chosen: Vec<Known> = Vec::new();
    for name in wanted {
        let device = find(known, name, start)?;
        if !chosen.iter().any(|c| c.id == device.id) {
            chosen.push(device.clone());
        }
    }
    Ok(chosen)
}

fn find<'a>(known: &'a [Known], wanted: &str, start: bool) -> Result<&'a Known, PowerError> {
    let has_id = |k: &&Known| k.id == wanted || k.on.as_ref().is_some_and(|i| i.id.as_str() == wanted);
    if let Some(k) = known.iter().find(has_id) {
        return Ok(k);
    }
    let named: Vec<&Known> = known.iter().filter(|k| simple(&k.name) == simple(wanted)).collect();
    let on: Vec<&Known> = named.iter().copied().filter(|k| k.on.is_some()).collect();
    match (named.as_slice(), on.as_slice()) {
        ([], _) => Err(PowerError::Unknown { name: wanted.into() }),
        ([one], _) => Ok(one),
        (_, [one]) if !start => Ok(one),
        (many, _) => Err(PowerError::Ambiguous {
            name: wanted.into(),
            list: many.iter().map(|k| format!("{} {} ({})", k.name, k.os, k.id)).collect::<Vec<_>>().join(", "),
        }),
    }
}

/// `Pixel_9a`, `Pixel 9a` and `pixel 9A` are the same name.
fn simple(name: &str) -> String {
    name.chars().filter(|c| !c.is_whitespace() && *c != '_').flat_map(char::to_lowercase).collect()
}

#[cfg(test)]
mod tests {
    use orbit_core::{DeviceId, DeviceInfo, DeviceStatus, Platform};

    use super::*;
    use crate::power::Kind;

    fn sim(name: &str, id: &str, os: &str, on: bool) -> Known {
        let info = DeviceInfo::bare(DeviceId::new(id), Platform::Ios, DeviceStatus::Online);
        Known { kind: Kind::Simulator, name: name.into(), id: id.into(), os: os.into(), on: on.then_some(info) }
    }

    fn avd(name: &str, serial: Option<&str>) -> Known {
        let info = |s: &str| DeviceInfo::bare(DeviceId::new(s), Platform::Android, DeviceStatus::Online);
        Known { kind: Kind::Emulator, name: name.into(), id: name.into(), os: String::new(), on: serial.map(info) }
    }

    fn all() -> Vec<Known> {
        vec![
            sim("iPhone 18 Pro", "AAAA-1", "27.2", false),
            sim("iPhone 17", "BBBB-1", "26.4", false),
            sim("iPhone 17", "BBBB-2", "27.2", true),
            avd("Pixel_9a", Some("emulator-5554")),
            avd("Tablet", None),
        ]
    }

    fn ids(wanted: &[&str], start: bool) -> Result<Vec<String>, String> {
        let wanted: Vec<String> = wanted.iter().map(|s| s.to_string()).collect();
        choose(&all(), &wanted, start).map(|v| v.into_iter().map(|k| k.id).collect()).map_err(|e| e.to_string())
    }

    #[test]
    fn case_spaces_and_underscores_do_not_matter() {
        assert_eq!(ids(&["iphone 18 pro", "pixel 9a", "iPhone_18_Pro"], true).unwrap(), ["AAAA-1", "Pixel_9a"]);
    }

    #[test]
    fn an_id_is_matched_exactly() {
        assert_eq!(ids(&["BBBB-1", "emulator-5554"], true).unwrap(), ["BBBB-1", "Pixel_9a"]);
        assert!(ids(&["bbbb-1"], true).is_err());
    }

    /// Review Focus 4.
    #[test]
    fn one_device_named_twice_counts_once() {
        assert_eq!(
            ids(&["Pixel_9a", "emulator-5554", "iPhone 18 Pro", "AAAA-1"], true).unwrap(),
            ["Pixel_9a", "AAAA-1"]
        );
    }

    #[test]
    fn two_with_one_name_are_listed() {
        let e = ids(&["iPhone 17"], true).unwrap_err();
        for part in ["iPhone 17", "26.4", "27.2", "BBBB-1", "BBBB-2"] {
            assert!(e.contains(part), "{part} is missing in: {e}");
        }
    }

    /// As it always was: a name means the one that is on, when nothing is to be started.
    #[test]
    fn without_starting_the_one_that_is_on_is_meant() {
        assert_eq!(ids(&["iPhone 17"], false).unwrap(), ["BBBB-2"]);
        assert_eq!(ids(&["Tablet"], false).unwrap(), ["Tablet"], "found, so that the error can say it is off");
    }

    #[test]
    fn an_unknown_name_says_where_to_look() {
        let e = ids(&["Pixel 12"], true).unwrap_err();
        assert!(e.contains("Pixel 12") && e.contains("orbit devices --all"), "{e}");
    }
}
