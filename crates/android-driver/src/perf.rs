//! Reading how hard an app works from what `adb shell` prints. Checked on an Android 17
//! emulator (2026-12-21); older formats noted where they differ.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use orbit_driver::AppStats;

/// What the app's script printed, see `app_stats`.
#[derive(Debug, PartialEq)]
pub enum Reading {
    Running(AppStats),
    /// With the bytes counted for it until now, received and sent.
    NotRunning(Option<(u64, u64)>),
}

pub fn reading(out: &str, app: &str) -> Reading {
    let parts: Vec<&str> = out.split("ORBIT_SPLIT").collect();
    let part = |i: usize| parts.get(i).copied().unwrap_or("");
    let tps = part(3).trim().parse().unwrap_or(100);
    let uid: Option<u32> = part(4).trim().parse().ok();
    let net = uid.and_then(|u| uid_bytes(part(6), u).or_else(|| qtaguid_bytes(part(7), u)));
    let own = uid.is_some_and(|u| own_uid(u, part(5)));
    if out.contains("ORBIT_NOPID") {
        return Reading::NotRunning(net.filter(|_| own));
    }
    let mut stats = AppStats {
        cpu_time: processes(part(0), tps),
        cpu_at: uptime(part(1)),
        memory: memory_of_all(part(2)),
        ..Default::default()
    };
    // It was found, and ended before any of its numbers could be read.
    if stats.cpu_time.is_none() && stats.memory.is_none() {
        return Reading::NotRunning(net.filter(|_| own));
    }
    if stats.memory.is_none() {
        stats.missing.push("memory: the device gave no number for the app".into());
    }
    if stats.cpu_time.is_none() {
        stats.missing.push("CPU: the device gave no number for the app".into());
    }
    match net {
        Some(_) if !own => {
            stats.missing.push(format!("network: Android counts {app} together with other apps"));
        }
        Some((rx, tx)) => {
            stats.rx = Some(rx);
            stats.tx = Some(tx);
        }
        None => stats.missing.push("network: this Android does not count bytes per app for the shell".into()),
    }
    // Whose connection it is shows by the same id.
    if let Some(uid) = uid.filter(|_| net.is_some() && own) {
        stats.servers = servers(part(8), uid);
        if stats.servers.is_none() {
            stats.missing.push("servers: this Android does not let the shell see connections".into());
        }
    }
    Reading::Running(stats)
}

/// CPU time from `/proc/<pid>/stat`: utime and stime (fields 14 and 15) in clock ticks. The
/// process name (field 2) may hold spaces and brackets, so fields are counted after its `)`.
pub fn cpu_time(stat: &str, ticks_per_second: u64) -> Option<Duration> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // After the name: state is field 3, so utime (14) and stime (15) are at 11 and 12.
    let utime: u64 = f.get(11)?.parse().ok()?;
    let stime: u64 = f.get(12)?.parse().ok()?;
    let tps = ticks_per_second.max(1);
    Some(Duration::from_millis((utime + stime) * 1000 / tps))
}

/// CPU time by process, from the `stat` lines of all of them.
pub fn processes(stats: &str, ticks_per_second: u64) -> Option<BTreeMap<u32, Duration>> {
    let one = |stat: &str| Some((stat.split_whitespace().next()?.parse().ok()?, cpu_time(stat, ticks_per_second)?));
    let cpu: BTreeMap<u32, Duration> = stats.lines().filter_map(one).collect();
    (!cpu.is_empty()).then_some(cpu)
}

/// Time since the device started, from `/proc/uptime`.
pub fn uptime(text: &str) -> Option<Duration> {
    Duration::try_from_secs_f64(text.split_whitespace().next()?.parse().ok()?).ok()
}

/// Memory of all processes: per process the marker line `ORBIT_PROC` and the total of its
/// `dumpsys meminfo`. One that ended before it was read has an empty part.
pub fn memory_of_all(text: &str) -> Option<u64> {
    text.split("ORBIT_PROC").skip(1).filter_map(memory_pss).reduce(|a, b| a + b)
}

/// Whether what Android counts for `uid` is one app's alone, from `cmd package list packages
/// --uid`. Ids below 10000 are the system's, and apps of one maker may share one.
pub fn own_uid(uid: u32, packages: &str) -> bool {
    uid % 100_000 >= 10_000 && packages.lines().filter(|l| l.starts_with("package:")).count() == 1
}

/// Total PSS in bytes from `dumpsys meminfo <pid>`: `TOTAL PSS: 61128` (Android 10+) or the
/// `TOTAL` row of the table (`TOTAL    61128 …`, older).
pub fn memory_pss(meminfo: &str) -> Option<u64> {
    for line in meminfo.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("TOTAL PSS:") {
            return rest.split_whitespace().next()?.parse::<u64>().ok().map(|kb| kb * 1024);
        }
    }
    meminfo.lines().find_map(|l| {
        let mut w = l.split_whitespace();
        (w.next()? == "TOTAL").then_some(())?;
        w.next()?.parse::<u64>().ok().map(|kb| kb * 1024)
    })
}

/// Bytes received and sent by `uid` from the live counters in `dumpsys netstats`
/// (`mAppUidStatsMap`: `uid rxBytes rxPackets txBytes txPackets`, Android 10+).
pub fn uid_bytes(netstats: &str, uid: u32) -> Option<(u64, u64)> {
    let mut lines = netstats.lines().skip_while(|l| !l.trim_start().starts_with("mAppUidStatsMap:"));
    lines.next()?;
    let want = uid.to_string();
    for l in lines {
        let w: Vec<&str> = l.split_whitespace().collect();
        if w.len() < 5 || w[0].parse::<u64>().is_err() {
            if w.first().is_some_and(|f| f.ends_with(':')) {
                break; // the next map
            }
            continue;
        }
        if w[0] == want {
            return Some((w[1].parse().ok()?, w[3].parse().ok()?));
        }
    }
    // The table is there but has no row for the app: it has used no network yet.
    netstats.contains("uid rxBytes").then_some((0, 0))
}

/// The same from `/proc/net/xt_qtaguid/stats` (Android 9 and older): untagged rows of `uid`,
/// all interfaces and counter sets added up.
pub fn qtaguid_bytes(stats: &str, uid: u32) -> Option<(u64, u64)> {
    let want = uid.to_string();
    let mut found = None;
    for l in stats.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        // idx iface acct_tag_hex uid_tag_int cnt_set rx_bytes rx_packets tx_bytes …
        if w.len() > 7 && w[2] == "0x0" && w[3] == want {
            let (r, t) = found.unwrap_or((0u64, 0u64));
            found = Some((r + w[5].parse::<u64>().unwrap_or(0), t + w[7].parse::<u64>().unwrap_or(0)));
        }
    }
    found
}

/// Whom `uid` is connected to, from `/proc/net/{tcp,tcp6,udp,udp6}`: `sl local remote st … uid`.
/// This device itself and sockets that only listen are left out. `None`: the device does not let
/// them be read.
pub fn servers(net: &str, uid: u32) -> Option<BTreeSet<SocketAddr>> {
    if net.contains("ORBIT_CLOSED") {
        return None;
    }
    let want = uid.to_string();
    let row = |l: &str| {
        let w: Vec<&str> = l.split_whitespace().collect();
        // A connection that was only asked for (02), or a socket waiting for others (0A).
        if w.len() < 8 || w[7] != want || matches!(w[3], "02" | "0A") {
            return None;
        }
        let (address, port) = w[2].split_once(':')?;
        let port = u16::from_str_radix(port, 16).ok()?;
        let ip = address_of(address)?;
        (port != 0 && !ip.is_loopback() && !ip.is_unspecified()).then(|| SocketAddr::new(ip, port))
    };
    Some(net.lines().filter_map(row).collect())
}

/// An address as Linux prints it: words of 32 bits, each with its lowest byte first.
fn address_of(hex: &str) -> Option<IpAddr> {
    if !hex.is_ascii() || !hex.len().is_multiple_of(8) {
        return None;
    }
    let mut bytes = Vec::new();
    for at in (0..hex.len()).step_by(8) {
        bytes.extend(u32::from_str_radix(&hex[at..at + 8], 16).ok()?.to_le_bytes());
    }
    if let Ok(v4) = <[u8; 4]>::try_from(bytes.as_slice()) {
        return Some(IpAddr::from(v4));
    }
    <[u8; 16]>::try_from(bytes).ok().map(|v6| IpAddr::from(v6).to_canonical())
}

/// Two readings of the same layer as one. Android keeps only the newest 64 frames (Android 17),
/// a second at 60 Hz. When the two do not meet, frames between them are lost, and only the newer
/// one is kept: joined, the hole would look like one very slow frame.
pub fn together(mut first: Vec<i64>, then: Vec<i64>) -> Vec<i64> {
    let Some(start) = then.first() else { return first };
    if first.last().is_none_or(|end| end < start) {
        return then;
    }
    first.retain(|t| t < start);
    first.extend(then);
    first
}

/// Layers with the app's name that it never draws into. Pictures of the starting animation stay
/// in the list long after it.
const NOT_DRAWN_INTO: [&str; 4] = ["Background for", "InputSink", "animation-leash", "ActivityRecord{"];

/// Layer names of `app` from `dumpsys SurfaceFlinger --list`, best first: the one a Flutter or
/// game surface draws into (`SurfaceView[…](BLAST)`), then the app's own windows (`VRI-…` on
/// Android 17).
/// Android 14+ prints `RequestedLayerState{NAME parentId=…}`; older ones print the name alone.
pub fn layers(list: &str, app: &str) -> Vec<String> {
    let mut names: Vec<String> = list
        .lines()
        .map(|l| {
            let l = l.trim();
            match l.strip_prefix("RequestedLayerState{") {
                Some(rest) => rest.split(" parentId=").next().unwrap_or(rest).trim_end_matches('}').to_string(),
                None => l.to_string(),
            }
        })
        .filter(|n| n.contains(app) && !NOT_DRAWN_INTO.iter().any(|other| n.contains(other)))
        .collect();
    let rank = |n: &String| {
        if n.contains("SurfaceView") && n.contains("BLAST") {
            0
        } else if n.contains("SurfaceView") {
            1
        } else if n.contains("BLAST") || n.starts_with("VRI-") {
            2
        } else {
            3
        }
    };
    names.sort_by_key(rank);
    names.dedup();
    names
}

/// `dumpsys SurfaceFlinger --latency NAME`: the refresh period, then one line per recent frame
/// (desired present, actual present, ready). Frames not yet shown are 0 or `i64::MAX`.
/// `None` when it tells of no frame: the newest (up to 18 seen) are listed only once more were
/// drawn, so an empty list does not mean that the screen stood still.
pub fn latency(text: &str) -> Option<(u64, Vec<i64>)> {
    let mut lines = text.lines();
    let refresh: u64 = lines.next()?.trim().parse().ok()?;
    let presents: Vec<i64> = lines
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            (w.len() == 3).then(|| w[1].parse::<i64>().ok()).flatten()
        })
        .filter(|t| *t > 0 && *t != i64::MAX)
        .collect();
    (!presents.is_empty()).then_some((refresh, presents))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_time_counts_after_the_name() {
        let stat = "27421 (com.android.settings) S 300 300 0 0 -1 1077952832 5000 0 0 0 40 33 0 0 20 0";
        assert_eq!(cpu_time(stat, 100), Some(Duration::from_millis(730)));
        let odd = "5 (a b) c)) S 1 1 0 0 -1 0 0 0 0 0 100 100 0 0";
        assert_eq!(cpu_time(odd, 100), Some(Duration::from_secs(2)));
        assert_eq!(cpu_time("garbage", 100), None);
    }

    #[test]
    fn every_process_of_the_app_counts() {
        let stats =
            "10 (com.x) S 1 1 0 0 -1 0 0 0 0 0 40 33 0 0 20 0\n11 (com.x:push) S 1 1 0 0 -1 0 0 0 0 0 10 0 0 0 20 0\n";
        let meminfo = "ORBIT_PROC\n  TOTAL PSS:  1000  TOTAL SWAP (KB): 5\nORBIT_PROC\n  TOTAL PSS:  500  TOTAL SWAP (KB): 5\nORBIT_PROC\n";
        let (cpu, memory) = (processes(stats, 100), memory_of_all(meminfo));
        let ms = |n| Duration::from_millis(n);
        assert_eq!(cpu, Some([(10, ms(730)), (11, ms(100))].into()));
        assert_eq!(memory, Some(1500 * 1024), "the third ended before it was read");
        assert_eq!((processes("", 100), memory_of_all("ORBIT_PROC\n")), (None, None));
    }

    #[test]
    fn the_time_since_the_phone_started() {
        assert_eq!(uptime("81234.56 300000.12\n"), Some(Duration::from_millis(81_234_560)));
        assert_eq!(uptime("cat: /proc/uptime: Permission denied"), None);
    }

    #[test]
    fn an_app_that_ended_while_it_was_read_is_not_running() {
        let net = "  mAppUidStatsMap:\n    uid rxBytes rxPackets txBytes txPackets\n    10244 5000 21 40 24\n";
        let out = |start: &str, stat: &str, memory: &str| {
            format!(
                "{start}{stat}ORBIT_SPLIT\n30.5 1\nORBIT_SPLIT\n{memory}ORBIT_SPLIT\n100\nORBIT_SPLIT\n10244\nORBIT_SPLIT\n\
                 package:com.x uid:10244\nORBIT_SPLIT\n{net}ORBIT_SPLIT\nORBIT_SPLIT\n"
            )
        };
        let stat = "7 (com.x) S 300 300 0 0 -1 1077952832 5000 0 0 0 40 33 0 0 20 0\n";
        let Reading::Running(s) = reading(&out("", stat, "ORBIT_PROC\n  TOTAL PSS:  100\n"), "com.x") else {
            panic!("it runs")
        };
        assert_eq!((s.memory, s.rx, s.tx), (Some(102_400), Some(5000), Some(40)));
        assert_eq!(s.cpu_time, Some([(7, Duration::from_millis(730))].into()));
        assert_eq!((s.servers, s.missing), (Some(BTreeSet::new()), vec![]));
        let closed = out("", stat, "ORBIT_PROC\n  TOTAL PSS:  100\n") + "ORBIT_CLOSED\n";
        let Reading::Running(s) = reading(&closed, "com.x") else { panic!("it runs") };
        assert_eq!((s.servers, s.rx), (None, Some(5000)));
        assert_eq!(s.missing, ["servers: this Android does not let the shell see connections"]);
        let gone = Reading::NotRunning(Some((5000, 40)));
        assert_eq!(reading(&out("ORBIT_NOPID\n", "", ""), "com.x"), gone);
        assert_eq!(reading(&out("", "", "ORBIT_PROC\n"), "com.x"), gone, "found, then gone");
        assert_eq!(reading("ORBIT_NOPID\n", "com.x"), Reading::NotRunning(None), "not installed");
    }

    #[test]
    fn an_id_shared_with_other_apps_is_not_the_apps_own() {
        assert!(own_uid(10168, "package:com.x uid:10168\n"));
        assert!(own_uid(1_010_168, "package:com.x uid:1010168\n"), "a second user");
        assert!(!own_uid(10168, "package:com.x uid:10168\npackage:com.y uid:10168\n"));
        assert!(!own_uid(1000, "package:com.android.settings uid:1000\n"), "the system's own id");
        assert!(!own_uid(10168, ""), "not known");
    }

    #[test]
    fn memory_from_new_and_old_meminfo() {
        let new = "** MEMINFO in pid 27421 [com.android.settings] **\n           TOTAL PSS:    61128            TOTAL RSS:   186012";
        assert_eq!(memory_pss(new), Some(61128 * 1024));
        let old = "  Native Heap  1000 …\n        TOTAL    52000    40000     1000\n";
        assert_eq!(memory_pss(old), Some(52000 * 1024));
        assert_eq!(memory_pss("nothing"), None);
    }

    #[test]
    fn live_uid_counters() {
        let ns = "BPF map content:\n  mCookieTagMap:\n    cookie=1 tag=0x1 uid=2000\n  mAppUidStatsMap:\n    uid rxBytes rxPackets txBytes txPackets\n    1073 51863 243 37410 413\n    10168 5719567 4014 101332 1483\n  mStatsMapA:\n    10168 1 2 3 4\n";
        assert_eq!(uid_bytes(ns, 10168), Some((5_719_567, 101_332)));
        // An app that has used no network has no row: zero, not unknown.
        assert_eq!(uid_bytes(ns, 1), Some((0, 0)));
        // What the run reads: the table's head and the app's row only.
        let read = "  mAppUidStatsMap:\n    uid rxBytes rxPackets txBytes txPackets\n    1000 580603 4436 126892 365\n";
        assert_eq!(uid_bytes(read, 1000), Some((580_603, 126_892)));
        assert_eq!(uid_bytes("mAppUidStatsMap: OK", 1000), None);
    }

    #[test]
    fn old_qtaguid_rows_add_up() {
        let s = "idx iface acct_tag_hex uid_tag_int cnt_set rx_bytes rx_packets tx_bytes tx_packets\n2 wlan0 0x0 10100 0 100 1 10 1\n3 wlan0 0x0 10100 1 50 1 5 1\n4 wlan0 0x3e800000000 10100 0 999 1 999 1\n5 wlan0 0x0 10200 0 7 1 7 1\n";
        assert_eq!(qtaguid_bytes(s, 10100), Some((150, 15)));
        assert_eq!(qtaguid_bytes(s, 1), None);
    }

    #[test]
    fn the_servers_of_an_app() {
        let row = |remote: &str, st: &str, uid: u32| {
            format!("   0: 0F02000A:A1B2 {remote} {st} 00000000:00000000 02:0000 00000000 {uid:5}        0 81 2 0\n")
        };
        let v4in6 = "0000000000000000FFFF0000040814AC:01BB";
        let net = String::from("  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid\n")
            + &row("F39342AC:01BB", "01", 10123)
            + &row("F39342AC:01BB", "08", 10123)
            + &row("01020304:0050", "01", 10200)
            + &row("0100007F:1F90", "01", 10123)
            + &row("00000000:0000", "0A", 10123)
            + &row(v4in6, "01", 10123)
            + &row("B80D0120000000000000000001000000:01BB", "01", 10123)
            + &row("00000000000000000000000001000000:01BB", "01", 10123)
            + "broken 1 2\n";
        let got: Vec<String> = servers(&net, 10123).unwrap().iter().map(ToString::to_string).collect();
        assert_eq!(got, ["172.20.8.4:443", "172.66.147.243:443", "[2001:db8::1]:443"]);
        assert_eq!(servers("", 10123), Some(BTreeSet::new()));
        assert_eq!(servers("ORBIT_CLOSED\n", 10123), None, "the device does not let them be read");
    }

    #[test]
    fn the_flutter_surface_comes_first() {
        let list = "RequestedLayerState{1df0e72 ActivityRecordInputSink com.x/.Main#4610 parentId=4602 z=-1}\n\
RequestedLayerState{a06ead8 com.x/com.x.Main#4618 parentId=4602}\n\
RequestedLayerState{898d1d7 SurfaceView[com.x/com.x.Main]#4825 parentId=4824 z=-2}\n\
RequestedLayerState{Background for 898d1d7 SurfaceView[com.x/com.x.Main]#4827 parentId=4825}\n\
RequestedLayerState{898d1d7 SurfaceView[com.x/com.x.Main](BLAST)#4826 parentId=4825}\n\
RequestedLayerState{other.app/.Main#1 parentId=1}";
        let l = layers(list, "com.x");
        assert_eq!(l[0], "898d1d7 SurfaceView[com.x/com.x.Main](BLAST)#4826");
        assert_eq!(l.len(), 3);
        // Android 17: the app draws into `VRI-…`; pictures of earlier starts stay in the list.
        let new = "RequestedLayerState{Surface(name=48970fb com.x/com.x.Main#48)/@0x2 - animation-leash of starting_reveal#49}\n\
RequestedLayerState{3960ceb com.x/com.x.Main#56 parentId=55}\n\
RequestedLayerState{VRI-com.x/com.x.Main#57 parentId=56}\n\
RequestedLayerState{ActivityRecord{16499252 u0 com.x/.Main t155}#55 parentId=54}";
        assert_eq!(layers(new, "com.x"), ["VRI-com.x/com.x.Main#57", "3960ceb com.x/com.x.Main#56"]);
        // Older Android: plain names.
        assert_eq!(
            layers("com.x/com.x.Main#0\nSurfaceView - com.x/com.x.Main#0", "com.x")[0],
            "SurfaceView - com.x/com.x.Main#0"
        );
    }

    #[test]
    fn two_readings_of_a_layer_lose_no_frame() {
        assert_eq!(together(vec![10, 20, 30], vec![20, 30, 40, 50]), [10, 20, 30, 40, 50]);
        assert_eq!(together(vec![], vec![20]), [20]);
        assert_eq!(together(vec![10], vec![]), [10]);
        // More frames than the list holds came in between: where some are missing stays open.
        assert_eq!(together(vec![10, 20], vec![50, 60]), [50, 60]);
    }

    #[test]
    fn frames_skip_the_unshown() {
        let t = "16666666\n0 0 0\n10 100 90\n20 9223372036854775807 110\n30 133 120\n";
        assert_eq!(latency(t), Some((16_666_666, vec![100, 133])));
        assert_eq!(latency(""), None);
        assert_eq!(latency("16666666\n\n"), None, "nothing told is not a still screen");
        assert_eq!(latency("16666666\n0 0 0\n"), None);
    }
}
