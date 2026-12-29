//! Reading how hard an app works from what `adb shell` prints. Checked on an Android 17
//! emulator (2026-12-21); older formats noted where they differ.

use std::time::Duration;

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

/// Layer names of `app` from `dumpsys SurfaceFlinger --list`, best first: the one a Flutter or
/// game surface draws into (`SurfaceView[…](BLAST)`), then the app's own windows.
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
        .filter(|n| n.contains(app) && !n.contains("Background for") && !n.contains("InputSink"))
        .collect();
    let rank = |n: &String| {
        if n.contains("SurfaceView") && n.contains("BLAST") {
            0
        } else if n.contains("SurfaceView") {
            1
        } else if n.contains("BLAST") {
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
pub fn latency(text: &str) -> Option<(u64, Vec<i64>)> {
    let mut lines = text.lines();
    let refresh: u64 = lines.next()?.trim().parse().ok()?;
    let presents = lines
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            (w.len() == 3).then(|| w[1].parse::<i64>().ok()).flatten()
        })
        .filter(|t| *t > 0 && *t != i64::MAX)
        .collect();
    Some((refresh, presents))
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
        // Older Android: plain names.
        assert_eq!(
            layers("com.x/com.x.Main#0\nSurfaceView - com.x/com.x.Main#0", "com.x")[0],
            "SurfaceView - com.x/com.x.Main#0"
        );
    }

    #[test]
    fn frames_skip_the_unshown() {
        let t = "16666666\n0 0 0\n10 100 90\n20 9223372036854775807 110\n30 133 120\n";
        assert_eq!(latency(t), Some((16_666_666, vec![100, 133])));
        assert_eq!(latency(""), None);
    }
}
