//! Wireless pairing and Wi-Fi connections over adb.
//!
//! Three separate operations, often confused with each other:
//!
//! - **Pairing** (`adb pair HOST:PORT CODE`) exchanges a key with a device
//!   that is showing a six-digit code under *Wireless debugging → Pair device
//!   with pairing code*. Android 11 and later. It is done **once** per machine;
//!   the pairing port is random and is **not** the port used afterwards.
//! - **Connecting** (`adb connect HOST:PORT`) attaches to an already-paired
//!   device on its wireless debugging port, which is also shown on that screen
//!   and changes whenever wireless debugging is toggled.
//! - **tcpip** (`adb tcpip 5555`) switches a device that is currently plugged
//!   in over to TCP on a fixed port, with no pairing at all. Older, simpler,
//!   and requires the cable once.
//!
//! The parsing matters more than it looks: **adb exits 0 on a failed
//! connect**, printing `failed to connect to ...` on stdout. Trusting the exit
//! status would report success for every typo. Every function here therefore
//! reads the text, and the text-reading parts are pure functions with tests.

use crate::adb::Adb;
use crate::error::AdbError;

/// The port `adb tcpip` switches a device to.
///
/// 5555 is the conventional default and what `adb connect HOST` assumes when
/// no port is given.
pub const DEFAULT_TCPIP_PORT: u16 = 5555;

/// What adb said about a `connect` or `pair` attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WirelessOutcome {
    /// The device is connected (or was already).
    Connected { address: String },
    /// Pairing succeeded. `address` is the *pairing* address, which is not the
    /// address to connect on afterwards.
    Paired { address: String },
    /// adb refused, with its own message. Kept verbatim: "failed to
    /// authenticate" and "connection refused" need different fixes, and
    /// summarising them loses that.
    Failed { message: String },
}

impl WirelessOutcome {
    /// Whether this outcome is a success.
    pub fn is_success(&self) -> bool {
        !matches!(self, Self::Failed { .. })
    }
}

/// Normalise what a human typed into `host:port`.
///
/// A bare host gets [`DEFAULT_TCPIP_PORT`], because that is what adb itself
/// assumes. Anything that is not plausibly an address is rejected here rather
/// than handed to adb, so the error names the real problem.
pub fn normalise_address(input: &str, default_port: u16) -> Result<String, AddressError> {
    let input = input.trim();
    if input.is_empty() {
        return Err(AddressError::Empty);
    }

    // An IPv6 literal is bracketed: [::1]:5555. Splitting on ':' would cut it
    // to pieces, so bracketed input is handled separately.
    if let Some(rest) = input.strip_prefix('[') {
        let (host, tail) = rest.split_once(']').ok_or(AddressError::Malformed)?;
        if host.is_empty() {
            return Err(AddressError::Malformed);
        }
        return match tail {
            "" => Ok(format!("[{host}]:{default_port}")),
            _ => {
                let port = tail.strip_prefix(':').ok_or(AddressError::Malformed)?;
                let port = parse_port(port)?;
                Ok(format!("[{host}]:{port}"))
            }
        };
    }

    match input.rsplit_once(':') {
        Some((host, port)) => {
            if host.is_empty() {
                return Err(AddressError::Malformed);
            }
            let port = parse_port(port)?;
            Ok(format!("{host}:{port}"))
        }
        None => {
            if input.contains(char::is_whitespace) {
                return Err(AddressError::Malformed);
            }
            Ok(format!("{input}:{default_port}"))
        }
    }
}

fn parse_port(port: &str) -> Result<u16, AddressError> {
    let port: u16 = port.parse().map_err(|_| AddressError::BadPort)?;
    if port == 0 {
        return Err(AddressError::BadPort);
    }
    Ok(port)
}

/// Why an address could not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AddressError {
    #[error("enter an address first")]
    Empty,
    #[error("that does not look like host:port")]
    Malformed,
    #[error("the port must be a number between 1 and 65535")]
    BadPort,
}

/// Read the result of `adb connect`.
///
/// Success: `connected to 192.168.1.5:5555` or `already connected to ...`.
/// Failure: `failed to connect to ...`, `cannot connect to ...`, or anything
/// else — which is treated as a failure rather than assumed to be fine.
pub fn parse_connect_output(output: &str, address: &str) -> WirelessOutcome {
    let line = first_meaningful_line(output);
    let lowered = line.to_ascii_lowercase();

    if lowered.starts_with("connected to") || lowered.starts_with("already connected to") {
        WirelessOutcome::Connected { address: address.to_string() }
    } else if line.is_empty() {
        // No output at all means adb did nothing we can confirm.
        WirelessOutcome::Failed { message: format!("adb said nothing about {address}") }
    } else {
        WirelessOutcome::Failed { message: line.to_string() }
    }
}

/// Read the result of `adb pair`.
///
/// Success: `Successfully paired to 192.168.1.5:37419 [guid=adb-...]`.
/// Failure: `Failed: protocol fault ...` or a wrong-code message.
pub fn parse_pair_output(output: &str, address: &str) -> WirelessOutcome {
    let line = first_meaningful_line(output);
    let lowered = line.to_ascii_lowercase();

    if lowered.starts_with("successfully paired") {
        WirelessOutcome::Paired { address: address.to_string() }
    } else if line.is_empty() {
        WirelessOutcome::Failed { message: format!("adb said nothing about pairing with {address}") }
    } else {
        WirelessOutcome::Failed { message: line.to_string() }
    }
}

/// The first line that carries information.
///
/// adb prints `* daemon not running; starting now at tcp:5037` and a blank
/// line before the real answer when it has to start its server, so taking
/// line 0 blindly would read the daemon notice as the result.
fn first_meaningful_line(output: &str) -> &str {
    output.lines().map(str::trim).find(|line| !line.is_empty() && !line.starts_with('*')).unwrap_or("")
}

/// Whether a serial looks like a wireless connection.
///
/// adb names wireless devices by their address, so `192.168.1.5:5555` is
/// wireless and `R5CT30ABCDE` is USB. `adb-<serial>-<suffix>._adb-tls-connect`
/// is the mDNS form that pairing can produce.
pub fn is_wireless_serial(serial: &str) -> bool {
    serial.contains("._adb-tls") || serial.rsplit_once(':').is_some_and(|(_, p)| !p.is_empty())
}

impl Adb {
    /// Pair with a device showing a pairing code.
    ///
    /// `address` is the **pairing** address from the phone's dialog, not the
    /// one listed above it. They are different ports, and using the wrong one
    /// gives a confusing `protocol fault` instead of a clear error.
    pub async fn pair(&self, address: &str, code: &str) -> Result<WirelessOutcome, AdbError> {
        // A non-zero exit here still carries a useful message, so a failed
        // command is turned back into an outcome rather than an error.
        match self.run_capturing(&["pair", address, code]).await {
            Ok(output) => Ok(parse_pair_output(&output, address)),
            Err(AdbError::CommandFailed { stderr, .. }) if !stderr.is_empty() => {
                Ok(WirelessOutcome::Failed { message: stderr })
            }
            Err(error) => Err(error),
        }
    }

    /// Connect to a paired device over Wi-Fi.
    pub async fn connect(&self, address: &str) -> Result<WirelessOutcome, AdbError> {
        match self.run_capturing(&["connect", address]).await {
            Ok(output) => Ok(parse_connect_output(&output, address)),
            Err(AdbError::CommandFailed { stderr, .. }) if !stderr.is_empty() => {
                Ok(WirelessOutcome::Failed { message: stderr })
            }
            Err(error) => Err(error),
        }
    }

    /// Drop a wireless connection. The device stays paired.
    pub async fn disconnect(&self, address: &str) -> Result<(), AdbError> {
        self.run_capturing(&["disconnect", address]).await?;
        Ok(())
    }

    /// Switch a USB-connected device to TCP mode on `port`.
    ///
    /// The cable can be unplugged afterwards, and the device is reached with
    /// [`Self::connect`] on its Wi-Fi address. The setting does not survive a
    /// reboot.
    pub async fn tcpip(&self, serial: &str, port: u16) -> Result<(), AdbError> {
        let port = port.to_string();
        self.run_capturing(&["-s", serial, "tcpip", &port]).await?;
        Ok(())
    }

    /// The device's Wi-Fi IP address, if it has one.
    ///
    /// Read from the device itself so the user does not have to find it in
    /// Settings. `ip route` names the interface that actually carries traffic,
    /// which `ifconfig` parsing would not.
    pub async fn wifi_address(&self, serial: &str) -> Result<Option<String>, AdbError> {
        let output = self.run_capturing(&["-s", serial, "shell", "ip", "route"]).await?;
        Ok(parse_wifi_address(&output))
    }
}

/// Pull the device's own address out of `ip route`.
///
/// A line looks like:
/// `192.168.1.0/24 dev wlan0 proto kernel scope link src 192.168.1.5`
/// The address after `src` on a `wlan` interface is the one we want. A
/// `rmnet`/mobile-data line also has a `src`, which is why the interface is
/// checked rather than taking the first match.
pub fn parse_wifi_address(output: &str) -> Option<String> {
    for line in output.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let is_wifi = fields.windows(2).any(|pair| pair[0] == "dev" && pair[1].starts_with("wlan"));
        if !is_wifi {
            continue;
        }
        if let Some(index) = fields.iter().position(|field| *field == "src")
            && let Some(address) = fields.get(index + 1)
        {
            return Some((*address).to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bare_host_gets_the_default_port() {
        let address = normalise_address("192.168.1.5", DEFAULT_TCPIP_PORT);
        assert_eq!(address.as_deref(), Ok("192.168.1.5:5555"));
    }

    #[test]
    fn an_explicit_port_is_kept() {
        let address = normalise_address(" 192.168.1.5:37419 ", DEFAULT_TCPIP_PORT);
        assert_eq!(address.as_deref(), Ok("192.168.1.5:37419"));
    }

    #[test]
    fn ipv6_keeps_its_brackets() {
        assert_eq!(normalise_address("[fe80::1]:5555", DEFAULT_TCPIP_PORT).as_deref(), Ok("[fe80::1]:5555"));
        assert_eq!(normalise_address("[fe80::1]", DEFAULT_TCPIP_PORT).as_deref(), Ok("[fe80::1]:5555"));
    }

    #[test]
    fn rubbish_is_rejected_before_adb_sees_it() {
        assert_eq!(normalise_address("", DEFAULT_TCPIP_PORT), Err(AddressError::Empty));
        assert_eq!(normalise_address("1.2.3.4:0", DEFAULT_TCPIP_PORT), Err(AddressError::BadPort));
        assert_eq!(normalise_address("1.2.3.4:http", DEFAULT_TCPIP_PORT), Err(AddressError::BadPort));
        assert_eq!(normalise_address("1.2.3.4:99999", DEFAULT_TCPIP_PORT), Err(AddressError::BadPort));
        assert_eq!(normalise_address("some host", DEFAULT_TCPIP_PORT), Err(AddressError::Malformed));
    }

    #[test]
    fn a_successful_connect_is_recognised() {
        let outcome = parse_connect_output("connected to 192.168.1.5:5555\n", "192.168.1.5:5555");
        assert_eq!(outcome, WirelessOutcome::Connected { address: "192.168.1.5:5555".to_string() });
    }

    #[test]
    fn an_existing_connection_is_not_an_error() {
        let outcome = parse_connect_output("already connected to 192.168.1.5:5555", "192.168.1.5:5555");
        assert!(outcome.is_success());
    }

    #[test]
    fn a_failed_connect_is_detected_despite_a_zero_exit_code() {
        // This is the whole reason the output is parsed: adb exits 0 here.
        let outcome =
            parse_connect_output("failed to connect to '192.168.1.9:5555': Connection refused", "192.168.1.9:5555");
        assert_eq!(
            outcome,
            WirelessOutcome::Failed {
                message: "failed to connect to '192.168.1.9:5555': Connection refused".to_string()
            }
        );
    }

    #[test]
    fn the_daemon_notice_is_skipped() {
        let output = "* daemon not running; starting now at tcp:5037\n\
                      * daemon started successfully\n\
                      connected to 192.168.1.5:5555\n";
        assert!(parse_connect_output(output, "192.168.1.5:5555").is_success());
    }

    #[test]
    fn silence_is_treated_as_failure() {
        assert!(!parse_connect_output("", "1.2.3.4:5555").is_success());
        assert!(!parse_pair_output("   \n", "1.2.3.4:37419").is_success());
    }

    #[test]
    fn pairing_messages_are_read() {
        let ok =
            parse_pair_output("Successfully paired to 192.168.1.5:37419 [guid=adb-R5CT30-xyz]", "192.168.1.5:37419");
        assert_eq!(ok, WirelessOutcome::Paired { address: "192.168.1.5:37419".to_string() });

        let bad = parse_pair_output("Failed: Wrong password or connection was dropped", "192.168.1.5:37419");
        assert!(!bad.is_success());
    }

    #[test]
    fn wifi_addresses_come_from_the_wlan_route() {
        let output = "10.0.0.0/8 dev rmnet_data0 proto kernel scope link src 10.1.2.3\n\
                      192.168.1.0/24 dev wlan0 proto kernel scope link src 192.168.1.5\n";
        assert_eq!(parse_wifi_address(output).as_deref(), Some("192.168.1.5"), "the mobile-data route must not win");
        assert_eq!(parse_wifi_address("").as_deref(), None);
    }

    #[test]
    fn wireless_serials_are_told_apart_from_usb_ones() {
        assert!(is_wireless_serial("192.168.1.5:5555"));
        assert!(is_wireless_serial("adb-R5CT30ABCDE-xYz._adb-tls-connect._tcp"));
        assert!(!is_wireless_serial("R5CT30ABCDE"));
    }
}
