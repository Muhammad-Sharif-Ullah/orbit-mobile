//! Android emulators on this computer: which there are, starting one, turning it off.

use std::fs::File;
use std::net::{Ipv4Addr, TcpListener};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::process::{Child, Command};
use tokio::time::{sleep, timeout};

use crate::adb::{Adb, LONG, SHORT, sdk_dirs};
use crate::error::AdbError;

/// The console ports adb looks at by itself. Each emulator also takes the port after it.
const FIRST_PORT: u16 = 5554;
const LAST_PORT: u16 = 5682;
const POLL: Duration = Duration::from_millis(500);
/// An emulator the user started may first save its state.
const TURNS_OFF: Duration = Duration::from_secs(60);

#[derive(Debug, thiserror::Error)]
pub enum EmulatorError {
    #[error(
        "the Android emulator was not found (looked in: {}). Install it in Android Studio (Settings > Android SDK > SDK Tools > Android Emulator), or set ANDROID_HOME to the SDK folder",
        searched.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
    )]
    NotFound { searched: Vec<PathBuf> },

    #[error("could not run {path}: {source}. Check that the file is executable and the disk is not full")]
    Spawn {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("`emulator -list-avds` failed: {detail}. Run it yourself to see why")]
    List { detail: String },

    #[error("the emulator {avd} ended while it was starting. It said:\n{said}")]
    Ended { avd: String, said: String },

    #[error(
        "the emulator {avd} did not finish starting within {} s; close other programs or start it once in Android Studio, then try again. It said:\n{said}",
        after.as_secs()
    )]
    TooSlow { avd: String, after: Duration, said: String },

    #[error("no free port for another emulator (5554 to 5682); turn one off first")]
    NoPort,

    #[error("the emulator {serial} did not turn off within {} s; close its window, or end it in Activity Monitor or Task Manager", TURNS_OFF.as_secs())]
    StaysOn { serial: String },

    #[error(transparent)]
    Adb(#[from] AdbError),
}

/// The `emulator` program of the Android SDK.
#[derive(Debug, Clone)]
pub struct Emulator {
    binary: PathBuf,
    past: Vec<String>,
}

impl Emulator {
    /// Look in `ANDROID_HOME`, `ANDROID_SDK_ROOT`, the SDK that `adb` belongs to, and the usual
    /// SDK folders.
    pub fn discover(adb: Option<&Adb>) -> Result<Self, EmulatorError> {
        let next_to_adb = adb
            .and_then(|a| a.binary().canonicalize().ok())
            .and_then(|b| b.parent().and_then(Path::parent).map(Path::to_path_buf));
        let name = if cfg!(windows) { "emulator.exe" } else { "emulator" };
        let (named, usual) = sdk_dirs();
        let searched: Vec<PathBuf> =
            named.into_iter().chain(next_to_adb).chain(usual).map(|d| d.join("emulator").join(name)).collect();
        match searched.iter().find(|p| p.is_file()) {
            Some(p) => Ok(Self::at(p.clone())),
            None => Err(EmulatorError::NotFound { searched }),
        }
    }

    /// Use a specific binary.
    pub fn at(binary: PathBuf) -> Self {
        Self { binary, past: Vec::new() }
    }

    /// Do not give these serials to the next emulator, as long as others are free.
    pub fn avoiding(self, past: Vec<String>) -> Self {
        Self { past, ..self }
    }

    /// The names of the emulators on this computer, on or off.
    pub async fn avds(&self) -> Result<Vec<String>, EmulatorError> {
        let mut cmd = Command::new(&self.binary);
        cmd.arg("-list-avds").stdin(Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        cmd.creation_flags(NO_CONSOLE);
        let list = |detail: String| EmulatorError::List { detail };
        let out = timeout(LONG, cmd.output())
            .await
            .map_err(|_| list(format!("no answer after {} s", LONG.as_secs())))?
            .map_err(|source| EmulatorError::Spawn { path: self.binary.clone(), source })?;
        if !out.status.success() {
            return Err(list(last_lines(&String::from_utf8_lossy(&out.stderr))));
        }
        Ok(parse_avds(&String::from_utf8_lossy(&out.stdout)))
    }

    /// Start an emulator and wait until it can be used. Returns its serial.
    ///
    /// Once it is ready it outlives this program, like one started in Android Studio. When this
    /// fails or is dropped before that, the emulator is ended.
    pub async fn start(&self, adb: &Adb, avd: &str, hidden: bool, limit: Duration) -> Result<String, EmulatorError> {
        // Started here so that no later call starts it with pipes attached (see `start_server`).
        let _ = adb.start_server().await;
        let used: Vec<u16> =
            adb.devices().await.unwrap_or_default().iter().filter_map(|d| port_of(&d.serial)).collect();
        let port = next_port(&used, &self.past, |p| TcpListener::bind((Ipv4Addr::LOCALHOST, p)).is_ok())
            .ok_or(EmulatorError::NoPort)?;
        let serial = format!("emulator-{port}");

        let failed = |source| EmulatorError::Spawn { path: self.binary.clone(), source };
        let log = std::env::temp_dir().join(format!("orbit-emulator-{}-{avd}-{port}.log", std::process::id()));
        let _ = std::fs::remove_file(&log);
        let file = File::create_new(&log).map_err(failed)?;
        let mut cmd = Command::new(&self.binary);
        cmd.args(start_args(avd, port, hidden)).stdin(Stdio::null());
        cmd.stdout(file.try_clone().map_err(failed)?).stderr(file);
        // Its own group: Ctrl-C in the terminal is for Orbit, which then decides what to turn off.
        #[cfg(unix)]
        cmd.process_group(0);
        #[cfg(windows)]
        cmd.creation_flags(NO_CONSOLE | 0x0000_0200); // CREATE_NEW_PROCESS_GROUP
        let mut starting = Starting { log: log.clone(), child: None };
        starting.child = Some(cmd.spawn().map_err(failed)?);

        let said = || last_lines(&String::from_utf8_lossy(&std::fs::read(&log).unwrap_or_default()));
        let ready = async {
            loop {
                if starting.has_ended() {
                    return Err(EmulatorError::Ended { avd: avd.into(), said: said() });
                }
                if answers(adb, &serial).await {
                    return Ok(());
                }
                sleep(POLL).await;
            }
        };
        let result = match timeout(limit, ready).await {
            Ok(r) => r,
            Err(_) => Err(EmulatorError::TooSlow { avd: avd.into(), after: limit, said: said() }),
        };
        result?;
        starting.child = None;
        Ok(serial)
    }
}

/// `CREATE_NO_WINDOW`: no console window flashes up.
#[cfg(windows)]
const NO_CONSOLE: u32 = 0x0800_0000;

/// An emulator that is not ready yet. It is ended when this is dropped with the child inside.
struct Starting {
    child: Option<Child>,
    /// What it prints. On Unix it goes on writing after the file is removed here; the space is
    /// given back when it ends.
    log: PathBuf,
}

impl Starting {
    fn has_ended(&mut self) -> bool {
        self.child.as_mut().is_some_and(|c| !matches!(c.try_wait(), Ok(None)))
    }
}

impl Drop for Starting {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.log);
        // `id` is `None` once the process has ended.
        let Some(id) = self.child.as_ref().and_then(Child::id) else { return };
        // The whole group, as the emulator starts helpers. First politely, so that its disk is
        // closed; the little script outlives Orbit, so this also holds after Ctrl-C.
        let mut end = if cfg!(windows) {
            let mut c = std::process::Command::new("taskkill");
            c.args(["/T", "/F", "/PID", &id.to_string()]);
            c
        } else {
            let mut c = std::process::Command::new("sh");
            c.args(["-c", "kill -s TERM -- -$1; sleep 5; kill -s KILL -- -$1", "sh", &id.to_string()]);
            c
        };
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut end, 0);
        let ended = end.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        if ended.is_err()
            && let Some(c) = self.child.as_mut()
        {
            let _ = c.start_kill();
        }
    }
}

/// Turn an emulator off. Returns once it is gone.
pub async fn stop(adb: &Adb, serial: &str) -> Result<(), EmulatorError> {
    let avd = avd_of(adb, serial).await;
    adb.run(&["-s", serial, "emu", "kill"], SHORT).await?;
    let gone = async {
        loop {
            // No answer from adb does not mean that it is gone.
            let gone = adb.devices().await.is_ok_and(|all| all.iter().all(|d| d.serial != serial));
            // Its process ends a little after adb has lost it, and blocks a new start until then.
            let running = match &avd {
                Some(avd) => is_running(avd).await == Some(true),
                None => false,
            };
            if gone && !running {
                return;
            }
            sleep(POLL).await;
        }
    };
    timeout(TURNS_OFF, gone).await.map_err(|_| EmulatorError::StaysOn { serial: serial.into() })
}

/// Whether an emulator has finished starting: apps can be opened.
pub async fn answers(adb: &Adb, serial: &str) -> bool {
    let probe = "getprop sys.boot_completed; pm path android";
    adb.shell(serial, probe, SHORT).await.is_ok_and(|out| is_ready(&out))
}

/// The name of the emulator behind a serial. `None` for a phone.
pub async fn avd_of(adb: &Adb, serial: &str) -> Option<String> {
    port_of(serial)?;
    parse_avd_name(&adb.run(&["-s", serial, "emu", "avd", "name"], SHORT).await.ok()?)
}

/// What adb knows about an emulator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// `None`: no emulator said that it has this name.
    pub serial: Option<String>,
    /// Some emulator did not tell its name; it may be the wanted one.
    pub unnamed: bool,
}

/// Look for a running emulator by its name. `name` may also be a serial.
pub async fn find(adb: &Adb, name: &str) -> Result<Found, AdbError> {
    let mut unnamed = false;
    for line in adb.devices().await? {
        let avd = if line.serial == name { None } else { avd_of(adb, &line.serial).await };
        if line.serial == name || avd.as_deref() == Some(name) {
            return Ok(Found { serial: Some(line.serial), unnamed: false });
        }
        unnamed |= avd.is_none() && port_of(&line.serial).is_some();
    }
    Ok(Found { serial: None, unnamed })
}

/// Whether the process of an emulator is there. `None` when that cannot be told, as on Windows.
pub async fn is_running(avd: &str) -> Option<bool> {
    Some(mark_in(&processes().await?, avd).is_some())
}

/// Something that differs between two starts of the same emulator. `None` when it is off, and
/// always on Windows, which has no `ps`.
pub async fn boot_mark(avd: &str) -> Option<String> {
    mark_in(&processes().await?, avd)
}

/// Whether a running emulator has no window. `None` when it is off, and always on Windows.
pub async fn is_hidden(avd: &str) -> Option<bool> {
    hidden_in(&processes().await?, avd)
}

/// Start time and command of each process.
async fn processes() -> Option<String> {
    let mut cmd = Command::new("ps");
    // `ww`: whole command lines. `LC_ALL`: the same text from a terminal and from the app.
    cmd.args(["-axww", "-o", "lstart=,command="]).env("LC_ALL", "C").stdin(Stdio::null()).kill_on_drop(true);
    let out = timeout(SHORT, cmd.output()).await.ok()?.ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The words of the emulator's start time and of its command.
fn process_of<'a>(ps: &'a str, avd: &str) -> Option<(Vec<&'a str>, Vec<&'a str>)> {
    ps.lines().find_map(|line| {
        let mut start: Vec<&str> = line.split_whitespace().collect();
        let command = (start.len() > 5).then(|| start.split_off(5))?;
        let named =
            command.windows(2).any(|w| w == ["-avd", avd]) || command.iter().any(|w| w.strip_prefix('@') == Some(avd));
        (command.first()?.contains("qemu-system") && named).then_some((start, command))
    })
}

fn mark_in(ps: &str, avd: &str) -> Option<String> {
    process_of(ps, avd).map(|(start, _)| start.join(" "))
}

fn hidden_in(ps: &str, avd: &str) -> Option<bool> {
    let (_, command) = process_of(ps, avd)?;
    Some(command.contains(&"-no-window") || command.first().is_some_and(|c| c.ends_with("-headless")))
}

pub fn start_args(avd: &str, port: u16, hidden: bool) -> Vec<String> {
    let port = port.to_string();
    // A test never changes the state the user saved for quick starts.
    let mut args = vec!["-avd", avd, "-port", &port, "-no-snapshot-save"];
    if hidden {
        args.push("-no-window");
    }
    args.into_iter().map(String::from).collect()
}

/// The first even port that is free together with the one after it.
pub fn free_port(used: &[u16], is_free: impl Fn(u16) -> bool) -> Option<u16> {
    (FIRST_PORT..=LAST_PORT).step_by(2).find(|p| !used.contains(p) && is_free(*p) && is_free(p + 1))
}

/// A port that `past` serials did not have, when there is one: the next emulator of a run must not
/// go by the name of an earlier one.
fn next_port(used: &[u16], past: &[String], is_free: impl Fn(u16) -> bool) -> Option<u16> {
    let taken: Vec<u16> = used.iter().copied().chain(past.iter().filter_map(|s| port_of(s))).collect();
    free_port(&taken, &is_free).or_else(|| free_port(used, &is_free))
}

fn port_of(serial: &str) -> Option<u16> {
    serial.strip_prefix("emulator-")?.parse().ok()
}

/// `emulator -list-avds` also prints log lines; a name has no spaces or other signs.
fn parse_avds(out: &str) -> Vec<String> {
    let is_name = |l: &&str| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
    out.lines().map(str::trim).filter(is_name).map(String::from).collect()
}

fn parse_avd_name(out: &str) -> Option<String> {
    out.lines().map(str::trim).find(|l| !l.is_empty()).filter(|l| *l != "OK").map(String::from)
}

fn is_ready(out: &str) -> bool {
    let mut lines = out.lines().map(str::trim);
    lines.next() == Some("1") && lines.any(|l| l.starts_with("package:"))
}

fn last_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    match lines.len() {
        0 => "(nothing)".into(),
        n => lines[n.saturating_sub(5)..].join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments() {
        assert_eq!(
            start_args("Pixel_9a", 5556, true),
            ["-avd", "Pixel_9a", "-port", "5556", "-no-snapshot-save", "-no-window"]
        );
        assert_eq!(start_args("Pixel_9a", 5554, false), ["-avd", "Pixel_9a", "-port", "5554", "-no-snapshot-save"]);
    }

    #[test]
    fn a_port_needs_its_neighbour_too() {
        assert_eq!(free_port(&[], |_| true), Some(5554));
        assert_eq!(free_port(&[5554], |_| true), Some(5556));
        assert_eq!(free_port(&[], |p| p != 5555 && p != 5556), Some(5558));
        assert_eq!(free_port(&[], |_| false), None);
        assert_eq!(free_port(&[], |p| p >= 5682), Some(5682));
    }

    #[test]
    fn a_port_of_this_run_is_taken_again_only_when_no_other_is_left() {
        let past = ["emulator-5554".to_string()];
        assert_eq!(next_port(&[5556], &past, |_| true), Some(5558));
        assert_eq!(next_port(&[], &past, |p| p < 5556), Some(5554));
    }

    #[test]
    fn the_list_has_no_log_lines() {
        let out = "INFO    | Storing crashdata in: /tmp/x\nPixel_9a\r\nMedium.Phone-API_36\n\n";
        assert_eq!(parse_avds(out), ["Pixel_9a", "Medium.Phone-API_36"]);
    }

    #[test]
    fn the_name_comes_without_the_ok() {
        assert_eq!(parse_avd_name("Pixel_9a\r\nOK\r\n").as_deref(), Some("Pixel_9a"));
        assert_eq!(parse_avd_name("OK\r\n"), None);
        assert_eq!(parse_avd_name(""), None);
    }

    #[test]
    fn the_mark_is_the_start_time_of_that_emulator() {
        let ps = "Thu Dec 31 10:26:30 2026     /sdk/emulator/qemu/darwin-aarch64/qemu-system-aarch64 -avd Pixel_9a_2 -port 5554\n\
                  Thu Dec 31 10:28:00 2026     /sdk/emulator/qemu/darwin-aarch64/qemu-system-aarch64-headless -port 5556 -avd Pixel_9a\n\
                  Thu Dec 31 10:29:00 2026     grep -avd Pixel_10\n";
        assert_eq!(mark_in(ps, "Pixel_9a").as_deref(), Some("Thu Dec 31 10:28:00 2026"));
        assert_eq!(mark_in(ps, "Pixel_10"), None);
    }

    #[test]
    fn a_hidden_emulator_is_told_apart() {
        let ps = |c: &str| format!("Thu Dec 31 10:28:00 2026 /sdk/qemu/qemu-system-aarch64{c}\n");
        assert_eq!(hidden_in(&ps(" -avd P -port 5554"), "P"), Some(false));
        assert_eq!(hidden_in(&ps(" -avd P -no-window"), "P"), Some(true));
        assert_eq!(hidden_in(&ps("-headless -avd P"), "P"), Some(true));
        assert_eq!(hidden_in(&ps(" -avd P"), "Q"), None);
    }

    #[test]
    fn ready_means_started_and_answering() {
        assert!(is_ready("1\npackage:/system/framework/framework-res.apk\n"));
        assert!(!is_ready("\npackage:/system/framework/framework-res.apk\n"));
        assert!(!is_ready("1\ncmd: Can't find service: package\n"));
        assert!(!is_ready(""));
    }

    #[cfg(unix)]
    mod with_fakes {
        use std::os::unix::fs::PermissionsExt;

        use super::*;

        struct Fake {
            dir: PathBuf,
            emulator: Emulator,
            adb: Adb,
        }

        impl Drop for Fake {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.dir);
            }
        }

        fn script(path: &Path, body: &str) {
            std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        /// The fake emulator writes its process id to `pid`, then does `emulator`.
        fn fake(name: &str, emulator: &str, adb: &str) -> Fake {
            let dir = std::env::temp_dir().join(format!("orbit-emulator-test-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let pid = dir.join("pid");
            script(&dir.join("emulator"), &format!("echo $$ > '{}'\n{emulator}", pid.display()));
            script(&dir.join("adb"), adb);
            Fake { emulator: Emulator::at(dir.join("emulator")), adb: Adb::at(dir.join("adb")), dir }
        }

        /// The process id, which is written a moment after the start.
        fn pid(f: &Fake) -> String {
            for _ in 0..60 {
                match std::fs::read_to_string(f.dir.join("pid")) {
                    Ok(t) if t.ends_with('\n') => return t.trim().into(),
                    _ => std::thread::sleep(Duration::from_millis(50)),
                }
            }
            panic!("the fake emulator did not start");
        }

        fn alive(f: &Fake) -> bool {
            let pid = pid(f);
            std::process::Command::new("kill")
                .args(["-0", pid.trim()])
                .stderr(Stdio::null())
                .status()
                .unwrap()
                .success()
        }

        const READY: &str = "case \"$*\" in *boot_completed*) echo 1; echo package:/x;; esac";

        #[tokio::test]
        async fn one_that_ends_at_once_says_why() {
            let f = fake("ends", "echo 'INFO | hello'; echo 'ERROR | Not enough disk space'; exit 1", "exit 0");
            let e = f.emulator.start(&f.adb, "Ends", true, Duration::from_secs(20)).await.unwrap_err().to_string();
            assert!(e.contains("Ends") && e.contains("Not enough disk space"), "{e}");
        }

        #[tokio::test]
        async fn it_lives_on_when_ready() {
            let f = fake("ready", "exec sleep 30", READY);
            let serial = f.emulator.start(&f.adb, "Ready", true, Duration::from_secs(20)).await.unwrap();
            assert!(serial.starts_with("emulator-55") || serial.starts_with("emulator-56"), "{serial}");
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(alive(&f));
            std::process::Command::new("kill").arg(pid(&f)).status().unwrap();
        }

        #[tokio::test]
        async fn giving_up_ends_it() {
            let f = fake("late", "exec sleep 30", "exit 1");
            let e = f.emulator.start(&f.adb, "Late", true, Duration::from_secs(2)).await.unwrap_err().to_string();
            assert!(e.contains("2 s") && e.contains("Late"), "{e}");
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(!alive(&f));
        }

        /// Such as `adb devices` failing once while the emulator turns off.
        #[tokio::test]
        async fn no_answer_from_adb_does_not_mean_it_is_off() {
            let adb = "d=$(dirname \"$0\")\ncase \"$*\" in\n\
                *kill*) ;;\n\
                *devices*) echo x >> \"$d/asked\"\n\
                  [ $(wc -l < \"$d/asked\") -lt 3 ] && exit 1\n\
                  echo 'List of devices attached';;\n\
                *) exit 1;;\nesac";
            let f = fake("silent", "exit 0", adb);
            stop(&f.adb, "emulator-5554").await.unwrap();
            let asked = std::fs::read_to_string(f.dir.join("asked")).unwrap();
            assert_eq!(asked.lines().count(), 3);
        }

        #[tokio::test]
        async fn an_emulator_that_does_not_tell_its_name_is_reported() {
            let adb = "case \"$*\" in\n\
                *5554*name*) echo Pixel; echo OK;;\n\
                *name*) exit 1;;\n\
                *devices*) printf 'List of devices attached\\nPHONE\\tdevice\\nemulator-5554\\tdevice\\nemulator-5556\\tdevice\\n';;\n\
                esac";
            let f = fake("names", "exit 0", adb);
            let found = |serial: Option<&str>, unnamed| Found { serial: serial.map(String::from), unnamed };
            assert_eq!(find(&f.adb, "Pixel").await.unwrap(), found(Some("emulator-5554"), false));
            assert_eq!(find(&f.adb, "Tablet").await.unwrap(), found(None, true));
            assert_eq!(find(&f.adb, "PHONE").await.unwrap(), found(Some("PHONE"), false));
            let broken = fake("broken", "exit 0", "exit 1");
            assert!(find(&broken.adb, "Pixel").await.is_err());
        }

        #[tokio::test]
        async fn cancelling_ends_it() {
            let f = fake("cancel", "exec sleep 30", "exit 1");
            let start = f.emulator.start(&f.adb, "Cancel", true, Duration::from_secs(20));
            assert!(tokio::time::timeout(Duration::from_secs(2), start).await.is_err());
            let ours = format!("orbit-emulator-{}-Cancel-", std::process::id());
            let logs = std::fs::read_dir(std::env::temp_dir()).unwrap().flatten();
            assert_eq!(logs.filter(|e| e.file_name().to_string_lossy().starts_with(&ours)).count(), 0);
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(!alive(&f));
        }
    }

    /// Real start and stop, hidden: `ORBIT_TEST_AVD=<name> cargo test … -- --ignored`.
    #[tokio::test]
    #[ignore = "needs an emulator that is off"]
    async fn a_real_emulator_starts_and_stops() {
        let avd = std::env::var("ORBIT_TEST_AVD").unwrap();
        let adb = Adb::discover().unwrap();
        let emulator = Emulator::discover(Some(&adb)).unwrap();
        assert!(emulator.avds().await.unwrap().contains(&avd));
        assert_eq!(boot_mark(&avd).await, None, "the emulator is already on");
        let from = std::time::Instant::now();
        let serial = emulator.start(&adb, &avd, true, Duration::from_secs(180)).await.unwrap();
        println!("{serial} ready after {:?}", from.elapsed());
        assert_eq!(avd_of(&adb, &serial).await.as_deref(), Some(avd.as_str()));
        println!("mark {:?}", boot_mark(&avd).await.unwrap());
        let from = std::time::Instant::now();
        stop(&adb, &serial).await.unwrap();
        println!("off after {:?}", from.elapsed());
        assert_eq!(boot_mark(&avd).await, None);
    }
}
