//! How hard an app on an iOS simulator works. A simulator's app is a process on this Mac, so the
//! Mac's own tools measure it (checked 2026-12-21, iOS 27.2 simulator, macOS 27).

use std::time::Duration;

/// The app's process id from `simctl spawn UDID launchctl list`:
/// `89476  0  UIKitApplication:com.example.app[371e][rb-legacy]`.
pub fn app_pid(launchctl: &str, bundle: &str) -> Option<u32> {
    let label = format!("UIKitApplication:{bundle}[");
    launchctl.lines().find_map(|l| {
        let w: Vec<&str> = l.split_whitespace().collect();
        (w.len() >= 3 && w[2].starts_with(&label)).then(|| w[0].parse().ok()).flatten()
    })
}

/// CPU time from `ps -o time=`: `0:12.34`, `12:01.50` or `1:02:03.45`.
pub fn cpu_time(ps: &str) -> Option<Duration> {
    let parts: Vec<&str> = ps.trim().split(':').collect();
    let secs: f64 = parts.last()?.parse().ok()?;
    let mut total = secs;
    let mut scale = 60.0;
    for p in parts.iter().rev().skip(1) {
        total += p.parse::<f64>().ok()? * scale;
        scale *= 60.0;
    }
    (total.is_finite() && total >= 0.0).then(|| Duration::from_secs_f64(total))
}

/// The footprint in bytes from `footprint -p PID`: `Runner [89476]: 64-bit    Footprint: 442 MB`.
pub fn footprint(text: &str) -> Option<u64> {
    let rest = text.split("Footprint:").nth(1)?;
    let mut w = rest.split_whitespace();
    let n: f64 = w.next()?.parse().ok()?;
    let unit = match w.next()? {
        "B" => 1.0,
        "KB" => 1024.0,
        "MB" => 1024.0 * 1024.0,
        "GB" => 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((n * unit) as u64)
}

/// Bytes in and out of the process over the network, from
/// `nettop -p PID -L 1 -x -J interface,bytes_in,bytes_out`: the process row
/// (`Runner.89476,,983774,160292,`) less its connections on loopback (`lo0`). Loopback stays
/// inside the computer: a Flutter debug build streams megabytes a second to `flutter run`
/// that way, which is not the app's data use.
pub fn net_bytes(nettop: &str, pid: u32) -> Option<(u64, u64)> {
    // The last two numbers of a row.
    let pair = |row: &str| -> Option<(u64, u64)> {
        let mut n = row.split(',').filter_map(|f| f.trim().parse::<u64>().ok()).collect::<Vec<_>>().into_iter().rev();
        let out = n.next()?;
        Some((n.next()?, out))
    };
    let tag = format!(".{pid},");
    let (rx, tx) = pair(nettop.lines().find(|l| l.contains(&tag))?)?;
    let (lrx, ltx) = nettop
        .lines()
        .filter(|l| l.split(',').nth(1).is_some_and(|i| i.trim().starts_with("lo")))
        .filter_map(pair)
        .fold((0, 0), |(a, b), (c, d)| (a + c, b + d));
    Some((rx.saturating_sub(lrx), tx.saturating_sub(ltx)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_app_process() {
        let l = "PID\tStatus\tLabel\n89476\t0\tUIKitApplication:com.example.app[371e][rb-legacy]\n-\t0\tcom.apple.foo\n12\t0\tUIKitApplication:com.example.app.widget[1]\n";
        assert_eq!(app_pid(l, "com.example.app"), Some(89476));
        assert_eq!(app_pid(l, "com.example"), None);
    }

    #[test]
    fn cpu_times() {
        assert_eq!(cpu_time(" 0:12.50\n"), Some(Duration::from_millis(12_500)));
        assert_eq!(cpu_time("1:02:03.00"), Some(Duration::from_secs(3723)));
        assert_eq!(cpu_time("x"), None);
    }

    #[test]
    fn footprints() {
        assert_eq!(
            footprint("Runner [89476]: 64-bit    Footprint: 442 MB (16384 bytes per page)"),
            Some(442 * 1024 * 1024)
        );
        assert_eq!(footprint("Footprint: 1.5 GB"), Some(1_610_612_736));
        assert_eq!(footprint("no"), None);
    }

    #[test]
    fn network_row_of_the_process() {
        let n = ",bytes_in,bytes_out,\nRunner.89476,983774,160292,\ntcp4 1.2.3.4:5<->6.7.8.9:443,185383,35328,\n";
        assert_eq!(net_bytes(n, 89476), Some((983_774, 160_292)));
        assert_eq!(net_bytes(n, 1), None);
        // A Flutter debug build: the loopback link to `flutter run` is not data use.
        let flutter = ",interface,bytes_in,bytes_out,\nRunner.20330,,3959347,249969815,\n\
            tcp4 127.0.0.1:53947<->127.0.0.1:54719,lo0,579,289,\n\
            tcp4 192.168.1.20:54035<->1.0.0.1:443,en0,33011,4058,\n\
            tcp4 127.0.0.1:53947<->127.0.0.1:53957,lo0,3866334,249951844,\n\
            tcp4 127.0.0.1:53947<->*:*,lo0,,,\n";
        assert_eq!(net_bytes(flutter, 20330), Some((92_434, 17_682)));
    }
}
