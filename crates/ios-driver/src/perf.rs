//! How hard an app on an iOS simulator works. A simulator's app is a process on this Mac, so the
//! Mac's own tools measure it (checked 2026-12-21, iOS 27.2 simulator, macOS 27).

use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};
use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};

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

/// Arguments for a `nettop` that prints the bytes of a process and of its connections about once
/// a second until it is ended. Asked once (`-L 1`), nettop leaves out connections that have closed; one that keeps
/// running counts them on. Loopback is left out: it stays inside the computer, and a Flutter
/// debug build streams megabytes a second to `flutter run` that way.
/// It holds its lines back unless it writes to a terminal, which `script` gives it.
/// (Checked 2026-12-31, macOS 27.2.)
pub fn nettop_args(pid: u32) -> Vec<String> {
    let args = "-q /dev/null nettop -L 0 -s 1 -x -n -t external -t undefined -J state,bytes_in,bytes_out -p";
    args.split(' ').map(String::from).chain([pid.to_string()]).collect()
}

/// Bytes in and out of an app's process over the network, kept up to date by a program that
/// runs along. The program ends when this is dropped.
#[derive(Debug)]
pub struct NetWatch {
    pub pid: u32,
    bytes: tokio::sync::watch::Receiver<Option<(u64, u64)>>,
    servers: Arc<Mutex<BTreeSet<SocketAddr>>>,
    /// Ends with the watch.
    _program: tokio::process::Child,
}

impl NetWatch {
    /// `program` prints like `nettop`, see [`nettop_args`].
    pub fn start(program: &str, args: &[String], pid: u32) -> std::io::Result<Self> {
        let mut child = tokio::process::Command::new(program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let (tx, bytes) = tokio::sync::watch::channel(None);
        let servers: Arc<Mutex<BTreeSet<SocketAddr>>> = Arc::default();
        let seen = servers.clone();
        if let Some(out) = child.stdout.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(out).lines();
                // Nettop counts, but has not named the process yet.
                let mut unnamed = false;
                loop {
                    let next = lines.next_line();
                    let line = if unnamed {
                        match tokio::time::timeout(ROUND, next).await {
                            Ok(line) => line,
                            // It only names processes that have opened a connection.
                            Err(_) => {
                                tx.send_replace(Some((0, 0)));
                                unnamed = false;
                                continue;
                            }
                        }
                    } else {
                        next.await
                    };
                    let Ok(Some(line)) = line else { break };
                    match net_line(&line, pid) {
                        NetLine::Head => unnamed = tx.borrow().is_none(),
                        NetLine::Bytes(rx, sent) => {
                            tx.send_replace(Some((rx, sent)));
                            unnamed = false;
                        }
                        NetLine::Server(to) => {
                            seen.lock().unwrap_or_else(PoisonError::into_inner).insert(to);
                        }
                        NetLine::Other => {}
                    }
                }
                // What it said last would be taken for the present.
                tx.send_replace(None);
            });
        }
        Ok(Self { pid, bytes, servers, _program: child })
    }

    /// Whether its program is gone.
    pub fn ended(&self) -> bool {
        self.bytes.has_changed().is_err()
    }

    /// Whom the app has been connected to since this was last asked.
    pub fn servers(&self) -> BTreeSet<SocketAddr> {
        std::mem::take(&mut *self.servers.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The newest numbers. The first time it waits for them, at most `wait`.
    pub async fn bytes(&mut self, wait: Duration) -> Option<(u64, u64)> {
        let known = tokio::time::timeout(wait, self.bytes.wait_for(Option::is_some)).await;
        known.ok()?.ok().and_then(|b| *b)
    }
}

/// The lines of one round of `nettop` come together; a pause this long is the end of the round.
const ROUND: Duration = Duration::from_millis(300);

/// What a line of `nettop` says of the process.
#[derive(Debug, PartialEq)]
enum NetLine {
    /// The top of a round: nettop is counting.
    Head,
    Bytes(u64, u64),
    /// Whom one of its connections goes to.
    Server(SocketAddr),
    Other,
}

fn net_line(line: &str, pid: u32) -> NetLine {
    let line = line.trim();
    if line.ends_with(",bytes_in,bytes_out,") {
        return NetLine::Head;
    }
    // `Runner.89476,,983774,160292,`; the name may have commas of its own.
    let mut parts = line.trim_end_matches(',').rsplitn(4, ',');
    let (sent, got, state, name) = (parts.next(), parts.next(), parts.next(), parts.next());
    if let Some((_, to)) = line.split_once("<->") {
        // `tcp4 10.0.0.2:50774<->10.0.0.1:443,Established,8443,5288,`
        let mut to = to.split(',');
        let (to, state) = (to.next().unwrap_or_default(), to.next().unwrap_or_default());
        // Asked for, and maybe never answered.
        return server(to).filter(|_| state != "SynSent").map_or(NetLine::Other, NetLine::Server);
    }
    match (got.and_then(|n| n.parse().ok()), sent.and_then(|n| n.parse().ok())) {
        (Some(rx), Some(tx)) if state == Some("") && name.is_some_and(|n| n.ends_with(&format!(".{pid}"))) => {
            NetLine::Bytes(rx, tx)
        }
        _ => NetLine::Other,
    }
}

/// `172.66.147.243:443`, `[2001:db8::1]:443` or `2001:db8::1%en0.443`; `None` for `*:*` and this Mac.
fn server(text: &str) -> Option<SocketAddr> {
    let to = text.parse().ok().or_else(|| {
        let (ip, port) = text.rsplit_once('.')?;
        let ip: IpAddr = ip.split('%').next()?.parse().ok()?;
        Some(SocketAddr::new(ip.to_canonical(), port.parse().ok()?))
    })?;
    (to.port() != 0 && !to.ip().is_loopback() && !to.ip().is_unspecified()).then_some(to)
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
    fn reads_the_lines_of_nettop() {
        assert_eq!(net_line("^D\u{8}\u{8},state,bytes_in,bytes_out,\r", 89476), NetLine::Head);
        assert_eq!(net_line("Runner.89476,,983774,160292,\r", 89476), NetLine::Bytes(983_774, 160_292));
        assert_eq!(net_line("My, app.89476,,5,6,", 89476), NetLine::Bytes(5, 6));
        assert_eq!(net_line("Runner.9476,,1,2,", 89476), NetLine::Other);
        assert_eq!(net_line("Runner.89476,,,,", 89476), NetLine::Other);
        assert_eq!(net_line("", 89476), NetLine::Other);
        // With its connections under it.
        assert_eq!(net_line("^D\u{8}\u{8},state,bytes_in,bytes_out,\r", 7), NetLine::Head);
        assert_eq!(net_line("Tiny.7,,8443,5288,\r", 7), NetLine::Bytes(8443, 5288));
        let to = |line: &str| match net_line(line, 7) {
            NetLine::Server(s) => s.to_string(),
            other => format!("{other:?}"),
        };
        assert_eq!(to("udp4 192.168.1.20:50774<->172.66.147.243:443,,8443,5288,"), "172.66.147.243:443");
        assert_eq!(to("tcp4 192.168.1.20:50774<->172.66.147.243:80,Established,1,2,"), "172.66.147.243:80");
        assert_eq!(to("tcp6 2001:db8::2.50774<->2001:db8::1.443,Established,1,2,"), "[2001:db8::1]:443");
        assert_eq!(to("tcp6 [2001:db8::2]:50774<->[2001:db8::1]:443,Established,1,2,"), "[2001:db8::1]:443");
        assert_eq!(to("tcp6 fe80::2%en0.5<->fe80::1%en0.443,Established,1,2,"), "[fe80::1]:443");
        for none in [
            "tcp4 *:8080<->*:*,Listen,,,",
            "udp4 *:5353<->*:*,,1,2,",
            "tcp4 127.0.0.1:5<->127.0.0.1:80,Established,1,2,",
            "tcp4 10.0.0.2:5<->10.0.0.1:80,SynSent,0,0,",
        ] {
            assert_eq!(net_line(none, 7), NetLine::Other, "{none}");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_connection_between_two_readings_is_not_lost() {
        let head = "echo ,state,bytes_in,bytes_out,; echo App.7,,1,2,;";
        let to = |n: u8| format!("echo 'tcp4 10.0.0.2:5<->10.0.0.{n}:80,Established,1,2,';");
        let mut w = sh(&format!("{head} {} {head} {} {head} sleep 60", to(1), to(3)));
        w.bytes(Duration::from_secs(10)).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let got: Vec<String> = w.servers().iter().map(ToString::to_string).collect();
        assert_eq!(got, ["10.0.0.1:80", "10.0.0.3:80"]);
        assert!(w.servers().is_empty(), "each is told once");
    }

    #[cfg(unix)]
    fn sh(script: &str) -> NetWatch {
        NetWatch::start("sh", &["-c".into(), script.into()], 7).unwrap()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_newest_bytes_are_kept() {
        const LONG: Duration = Duration::from_secs(10);
        let mut w = sh(
            "echo ,state,bytes_in,bytes_out,; echo App.7,,10,20,; read x < /dev/null; sleep 0.5; echo ,state,bytes_in,bytes_out,; echo App.7,,30,40,; sleep 60",
        );
        assert_eq!(w.bytes(LONG).await, Some((10, 20)));
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(w.bytes(LONG).await, Some((30, 40)));
        // Counting, and the app has opened no connection: that is a real nothing.
        assert_eq!(sh("echo ,state,bytes_in,bytes_out,; sleep 60").bytes(LONG).await, Some((0, 0)));
        // No numbers at all are not a nothing.
        assert_eq!(sh("sleep 60").bytes(Duration::from_millis(200)).await, None);
        assert_eq!(sh("exit 1").bytes(LONG).await, None);
        // Ended early: what it said last is old.
        let mut w = sh("echo ,state,bytes_in,bytes_out,; echo App.7,,10,20,; sleep 0.5");
        assert_eq!(w.bytes(LONG).await, Some((10, 20)));
        assert!(!w.ended());
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(w.bytes(LONG).await, None);
        assert!(w.ended(), "so that a new one is started");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_program_ends_with_the_watch() {
        let file = std::env::temp_dir().join(format!("orbit-netwatch-{}", std::process::id()));
        let mut w = sh(&format!("echo $$ > {}; echo ,state,bytes_in,bytes_out,; exec sleep 60", file.display()));
        w.bytes(Duration::from_secs(10)).await;
        let pid = std::fs::read_to_string(&file).unwrap();
        let _ = std::fs::remove_file(&file);
        let alive = || std::process::Command::new("kill").args(["-0", pid.trim()]).output().unwrap().status.success();
        assert!(alive());
        drop(w);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!alive());
    }
}
