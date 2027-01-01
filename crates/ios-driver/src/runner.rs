//! Building and running the iOS helper (`agent-ios/`).

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use orbit_core::DeviceId;
use orbit_driver::in_use::{self, InUse, Using};
use tokio::process::{Child, Command};

use crate::setup::TeamState;

pub(crate) const SWIFT: &str = include_str!("../../../agent-ios/OrbitRunner/OrbitRunner.swift");
const PBXPROJ: &str = include_str!("../../../agent-ios/OrbitRunner.xcodeproj/project.pbxproj");
const SCHEME: &str =
    include_str!("../../../agent-ios/OrbitRunner.xcodeproj/xcshareddata/xcschemes/OrbitRunner.xcscheme");

/// The bundle id of the test runner app XCTest installs on simulators (`<test bundle id>.xctrunner`).
pub const RUNNER_BUNDLE: &str = "dev.orbit.runner.xctrunner";
/// On real devices the test bundle id carries the signing team: App IDs are unique per team.
const DEVICE_BUNDLE_PREFIX: &str = "dev.orbit.runner";
/// Its first answer took over 30 s on GitHub's busy Mac.
const VERSION_TIMEOUT: Duration = Duration::from_secs(120);
const BUILD_TIMEOUT: Duration = Duration::from_secs(600);
/// xcodebuild installs and starts the runner app: ~17 s measured on a warm simulator.
const START_TIMEOUT: Duration = Duration::from_secs(180);
/// See the helper: a `wait` longer than this restarts it (about 12 s) on the next request.
const IDLE_SECS: u64 = 300;

/// What a helper build is for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum BuildFor {
    /// Any simulator (one unsigned build serves them all).
    Simulator,
    /// One real device: the provisioning profile names the device, so each gets its own build.
    Device { udid: String, team: String },
}

type Built = Arc<tokio::sync::OnceCell<Result<PathBuf, String>>>;

/// Shared by every iOS driver of one Orbit process: builds each helper at most once.
#[derive(Debug, Default)]
pub struct IosHost {
    built: std::sync::Mutex<std::collections::HashMap<BuildFor, Built>>,
    simframes: tokio::sync::OnceCell<PathBuf>,
}

impl IosHost {
    pub fn new() -> Self {
        Self::default()
    }

    /// The `.xctestrun` file of a built helper, building it if this Xcode has none yet.
    pub async fn xctestrun(&self, kind: &BuildFor) -> Result<PathBuf, String> {
        self.built_by(kind, || build(kind.clone())).await
    }

    async fn built_by<F>(&self, kind: &BuildFor, build: impl FnOnce() -> F) -> Result<PathBuf, String>
    where
        F: Future<Output = Result<PathBuf, String>>,
    {
        let cell = {
            let mut map = self.built.lock().map_err(|_| "the iOS build cache lock is poisoned".to_string())?;
            Arc::clone(map.entry(kind.clone()).or_default())
        };
        let built = cell.get_or_init(build).await.clone();
        // The Mac was too busy, or the person has yet to sign in to Xcode or pick another team:
        // try again next time instead of repeating the old answer.
        if built.is_err()
            && let Ok(mut map) = self.built.lock()
            && map.get(kind).is_some_and(|c| Arc::ptr_eq(c, &cell))
        {
            map.remove(kind);
        }
        built
    }

    /// The simulator preview tool, compiled once per process; a failure is not remembered.
    pub(crate) async fn simframes(&self) -> Result<PathBuf, String> {
        self.simframes.get_or_try_init(crate::simframes::binary).await.cloned()
    }
}

/// The start of the error when more than one team could sign the helper (the desktop app
/// offers a choice when it sees it).
pub const SEVERAL_TEAMS: &str = "several development teams can sign the helper";

/// The start of the error when the device does not trust the developer certificate yet.
pub const NOT_TRUSTED: &str = "the device does not trust your developer certificate yet";

/// An Apple development team that has a signing certificate in this Mac's keychain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevTeam {
    pub id: String,
    pub organization: String,
}

/// Where the chosen team is remembered (macOS only: real iOS devices need a Mac).
pub fn team_file() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/orbit/ios-team"))
}

/// The team remembered with [`save_team`], if any.
pub fn saved_team() -> Option<String> {
    let text = std::fs::read_to_string(team_file()?).ok()?;
    let t = text.trim();
    is_team_id(t).then(|| t.to_string())
}

/// Remember `id` as the team that signs the helper (used when ORBIT_IOS_TEAM is not set).
pub fn save_team(id: &str) -> Result<PathBuf, String> {
    if !is_team_id(id) {
        return Err(format!("{id:?} is not a team id (10 letters and digits, e.g. AB12CD34EF)"));
    }
    let file = team_file().ok_or("HOME is not set, so the choice cannot be saved; set ORBIT_IOS_TEAM instead")?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    }
    std::fs::write(&file, format!("{id}\n")).map_err(|e| format!("could not write {}: {e}", file.display()))?;
    Ok(file)
}

fn is_team_id(t: &str) -> bool {
    !t.is_empty() && t.len() <= 20 && t.chars().all(|c| c.is_ascii_alphanumeric())
}

/// The Apple development team that signs the helper for real devices: `ORBIT_IOS_TEAM`, the
/// team chosen earlier ([`save_team`]), or the only team with an "Apple Development"
/// certificate in the keychain.
pub async fn signing_team() -> Result<String, String> {
    if let Some(t) = std::env::var("ORBIT_IOS_TEAM").ok().filter(|t| !t.trim().is_empty()) {
        let t = t.trim().to_string();
        if !is_team_id(&t) {
            return Err(format!("ORBIT_IOS_TEAM={t:?} is not a team id (10 letters and digits, e.g. AB12CD34EF)"));
        }
        return Ok(t);
    }
    match crate::setup::this_macs_team().await {
        TeamState::Chosen(t) => Ok(t),
        TeamState::Missing => Err("real iOS devices need the helper signed by you: sign in to Xcode (Settings > Accounts) so an \"Apple Development\" certificate is in the keychain, or set ORBIT_IOS_TEAM".into()),
        TeamState::Several(many) => Err(format!(
            "{SEVERAL_TEAMS}: choose one in Orbit's desktop app, or set ORBIT_IOS_TEAM to one of: {}",
            many.iter().map(|t| format!("{} ({})", t.id, t.organization)).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// The team of each "Apple Development" certificate in the keychain.
pub async fn development_teams() -> Vec<DevTeam> {
    let Ok(pem) = output(
        Command::new("security").args(["find-certificate", "-a", "-c", "Apple Development", "-p"]),
        Duration::from_secs(20),
    )
    .await
    else {
        return Vec::new();
    };
    let pem = String::from_utf8_lossy(&pem.stdout).into_owned();
    let mut teams = Vec::new();
    for cert in pem.split_inclusive("-----END CERTIFICATE-----").filter(|c| c.contains("BEGIN CERTIFICATE")) {
        let mut cmd = Command::new("openssl");
        cmd.args(["x509", "-noout", "-subject", "-nameopt", "multiline"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let Ok(mut child) = cmd.spawn() else { continue };
        if let Some(mut stdin) = child.stdin.take() {
            use tokio::io::AsyncWriteExt;
            let _ = stdin.write_all(cert.trim().as_bytes()).await;
        }
        let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output()).await else {
            continue;
        };
        if let Some((id, organization)) = parse_subject(&String::from_utf8_lossy(&out.stdout))
            && !teams.iter().any(|t: &DevTeam| t.id == id)
        {
            teams.push(DevTeam { id, organization });
        }
    }
    teams
}

/// Team id (OU) and organization (O) from `openssl x509 -subject -nameopt multiline`.
fn parse_subject(text: &str) -> Option<(String, String)> {
    let field = |key: &str| {
        text.lines().find_map(|l| {
            let (k, v) = l.trim().split_once('=')?;
            (k.trim() == key).then(|| v.trim().to_string())
        })
    };
    Some((field("organizationalUnitName")?, field("organizationName").unwrap_or_default()))
}

pub(crate) fn cache_root() -> PathBuf {
    if let Some(x) = std::env::var_os("XDG_CACHE_HOME") {
        return PathBuf::from(x).join("orbit");
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    home.join("Library/Caches/orbit")
}

/// FNV-1a: stable across runs and Rust versions (unlike `DefaultHasher`).
pub(crate) fn fnv(parts: &[&str]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in p.bytes().chain(std::iter::once(0)) {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

async fn output(cmd: &mut Command, timeout: Duration) -> Result<std::process::Output, String> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let child = cmd.spawn().map_err(|e| format!("cannot run xcodebuild ({e}); install Xcode"))?;
    tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| format!("xcodebuild did not finish within {timeout:?}; the Mac may be busy: close other programs or wait a little, then try again"))?
        .map_err(|e| e.to_string())
}

fn find_xctestrun(dir: &Path) -> Option<PathBuf> {
    // Unfinished builds (`.tmp-<pid>`) are never used.
    let products = dir.join("dd/Build/Products");
    std::fs::read_dir(products)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "xctestrun"))
}

/// Where the helper for `kind` is cached: one folder per Xcode version and helper source.
async fn build_dir(kind: &BuildFor) -> Result<PathBuf, String> {
    let version = output(Command::new("xcodebuild").arg("-version"), VERSION_TIMEOUT).await?;
    let version = String::from_utf8_lossy(&version.stdout).into_owned();
    let hash = fnv(&[SWIFT, PBXPROJ, SCHEME, &version]);
    Ok(match kind {
        BuildFor::Simulator => cache_root().join("ios-runner").join(format!("{hash:016x}")),
        BuildFor::Device { udid, team } => {
            cache_root().join("ios-runner-device").join(format!("{udid}-{team}-{hash:016x}"))
        }
    })
}

/// When the provisioning profile inside an app ends (seconds since 1970). The profile is a
/// signed blob with its property list in plain text: `<key>ExpirationDate</key><date>…Z</date>`.
fn profile_expiry(profile: &[u8]) -> Option<u64> {
    let text = String::from_utf8_lossy(profile);
    let rest = text.split_once("<key>ExpirationDate</key>")?.1;
    let date = rest.split_once("<date>")?.1.split_once("</date>")?.0;
    let n: Vec<u64> = date.split(|c: char| !c.is_ascii_digit()).filter_map(|p| p.parse().ok()).collect();
    let [y, m, d, h, min, s] = n[..] else { return None };
    if y < 1970 || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // Days since 1970-01-01, counting years from March so that a leap day comes last.
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    let days = y * 365 + y / 4 - y / 100 + y / 400 + (m * 153 + 2) / 5 + d - 1;
    Some(days.checked_sub(719_468)? * 86_400 + h * 3600 + min * 60 + s)
}

/// The build in `dir`, unless its provisioning profile has ended or ends within the hour: iOS
/// refuses such an app (a free account's profile lasts a week).
fn find_usable(dir: &Path, now: u64) -> Option<PathBuf> {
    let run = find_xctestrun(dir)?;
    let folders = std::fs::read_dir(run.parent()?).ok()?.flatten().map(|e| e.path()).filter(|p| p.is_dir());
    for app in folders.filter_map(|f| std::fs::read_dir(f).ok()).flatten().flatten() {
        let profile = std::fs::read(app.path().join("embedded.mobileprovision")).ok();
        if profile.as_deref().and_then(profile_expiry).is_some_and(|end| end <= now + 3600) {
            return None;
        }
    }
    Some(run)
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or_default()
}

/// Whether the helper for this device and team is in the cache (nothing is built).
pub async fn helper_is_built(udid: &str, team: &str) -> bool {
    let kind = BuildFor::Device { udid: udid.to_string(), team: team.to_string() };
    build_dir(&kind).await.is_ok_and(|dir| find_usable(&dir, unix_now()).is_some())
}

async fn build(kind: BuildFor) -> Result<PathBuf, String> {
    let dir = build_dir(&kind).await?;
    if let Some(found) = find_usable(&dir, unix_now()) {
        return Ok(found);
    }
    // One whose profile ended would keep the new build from moving into place.
    let _ = std::fs::remove_dir_all(&dir);
    // Build in a private folder, then move it into place: two Orbit processes can build at once.
    let tmp = dir.with_extension(format!("tmp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let src = tmp.join("src");
    let write = |rel: &str, text: &str| -> Result<(), String> {
        let p = src.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))
    };
    write("OrbitRunner/OrbitRunner.swift", SWIFT)?;
    write("OrbitRunner.xcodeproj/project.pbxproj", PBXPROJ)?;
    write("OrbitRunner.xcodeproj/xcshareddata/xcschemes/OrbitRunner.xcscheme", SCHEME)?;
    let mut cmd = Command::new("xcodebuild");
    cmd.args(["build-for-testing", "-project"])
        .arg(src.join("OrbitRunner.xcodeproj"))
        .args(["-scheme", "OrbitRunner", "-derivedDataPath"])
        .arg(tmp.join("dd"))
        .arg("-quiet");
    match &kind {
        BuildFor::Simulator => {
            cmd.args(["-destination", "generic/platform=iOS Simulator"]);
        }
        BuildFor::Device { udid, team } => {
            // Automatic signing; Xcode registers the device with the team and makes the profile.
            cmd.args(["-destination", &format!("id={udid}")])
                .args(["-allowProvisioningUpdates", "-allowProvisioningDeviceRegistration"])
                .arg(format!("DEVELOPMENT_TEAM={team}"))
                .arg("CODE_SIGN_STYLE=Automatic")
                .arg("CODE_SIGN_IDENTITY=Apple Development")
                .arg(format!("PRODUCT_BUNDLE_IDENTIFIER={DEVICE_BUNDLE_PREFIX}.{team}"));
        }
    }
    let out = output(&mut cmd, BUILD_TIMEOUT).await?;
    if !out.status.success() {
        // Compiler errors go to stdout, signing errors to stderr.
        let err = format!("{}\n{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        let mut tail: Vec<&str> = err.lines().filter(|l| l.contains("error:")).map(str::trim).collect();
        tail.dedup();
        tail.truncate(5);
        let _ = std::fs::remove_dir_all(&tmp);
        let hint = if matches!(kind, BuildFor::Device { .. }) {
            " (signing: check that Xcode > Settings > Accounts is signed in for this team, or pick another with ORBIT_IOS_TEAM)"
        } else {
            ""
        };
        return Err(format!("building the iOS helper failed: {}{hint}", tail.join(" | ")));
    }
    if std::fs::rename(&tmp, &dir).is_err() {
        // Another process finished first; use its build.
        let _ = std::fs::remove_dir_all(&tmp);
    }
    let prefix = match &kind {
        BuildFor::Simulator => String::new(),
        BuildFor::Device { udid, team } => format!("{udid}-{team}-"),
    };
    prune_old_builds(&dir, &prefix);
    find_xctestrun(&dir).ok_or_else(|| format!("the iOS helper build left no .xctestrun in {}", dir.display()))
}

/// Remove builds for other Xcode versions or older helper sources (each is about 120 MB): in
/// the same folder, with the same `prefix` (device and team), and finished. Folders still being
/// built (`.tmp-<pid>`) are left alone.
fn prune_old_builds(keep: &Path, prefix: &str) {
    let Some(parent) = keep.parent() else { return };
    for entry in std::fs::read_dir(parent).into_iter().flatten().flatten() {
        let p = entry.path();
        let is_build = p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            n.strip_prefix(prefix).is_some_and(|hash| hash.len() == 16 && hash.chars().all(|c| c.is_ascii_hexdigit()))
        });
        // An unfinished build of an Orbit that was killed: nobody builds for 30 minutes.
        let stale_tmp =
            p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(prefix) && n.contains(".tmp-"))
                && entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > Duration::from_secs(30 * 60)));
        if p != keep && (is_build || stale_tmp) {
            let _ = std::fs::remove_dir_all(&p);
        }
    }
}

/// Where a helper runs and how the Mac reaches it.
#[derive(Debug, Clone)]
pub struct RunOn {
    pub udid: String,
    pub kind: BuildFor,
    /// The address the helper listens on and Orbit connects to: 127.0.0.1 on simulators, the
    /// CoreDevice tunnel address on devices.
    pub address: String,
}

/// A running helper on one simulator or device.
#[derive(Debug)]
pub struct Runner {
    port: u16,
    address: String,
    udid: String,
    simulator: bool,
    work: PathBuf,
    // Held for `kill_on_drop`. None: another Orbit's helper, used and left running.
    _child: Option<Child>,
    // Tells other Orbits that this one is connected.
    _in_use: Option<InUse>,
}

/// Where a running helper says how to reach it, so that a second Orbit (the app and the command
/// at once) uses it: a device takes one helper, and starting another ends the first.
fn share_file(udid: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Caches/orbit/helpers").join(format!("{udid}.txt")))
}

/// Which helper source a running helper was built from: one built from other code is not shared.
fn source_tag() -> String {
    // FNV-1a: stable across runs and builds, unlike the standard hasher.
    let h = SWIFT.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{h:016x}")
}

/// The note an Orbit leaves for others: `address port source`.
fn note(address: &str, port: u16) -> String {
    format!("{address} {port} {}\n", source_tag())
}

/// Address and port from a note. A helper built from other code is shared too: the simulator
/// has room for one, and starting a second would end the first (and the other Orbit's view).
/// The third word says whether it is the same code, for the log.
fn read_note(text: &str) -> Option<(String, u16, bool)> {
    let mut words = text.split_whitespace();
    let (address, port) = (words.next()?.to_string(), words.next()?.parse().ok()?);
    Some((address, port, words.next() == Some(source_tag().as_str())))
}

/// `address port` of the helper another Orbit started on this device, if it answers.
async fn shared_helper(udid: &str) -> Option<(String, u16)> {
    let (address, port, same) = read_note(&std::fs::read_to_string(share_file(udid)?).ok()?)?;
    // A different build still works for nearly everything; restarting every Orbit updates it.
    let _ = same;
    let alive = matches!(crate::http::get(&address, port, "/ping", Duration::from_secs(2)).await, Ok((200, _)));
    alive.then_some((address, port))
}

impl Runner {
    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    /// Whether xcodebuild is gone (the device was unplugged, the helper was idle too long).
    pub fn ended(&mut self) -> bool {
        // Another Orbit's helper: its requests say when it is gone.
        self._child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(Some(_))))
    }

    pub async fn start(host: &IosHost, on: &RunOn) -> Result<Self, String> {
        let udid = on.udid.as_str();
        let simulator = on.kind == BuildFor::Simulator;
        let _in_use = in_use::hold(&in_use::folder(), &DeviceId::new(udid), Using::Open);
        let _starting = match share_file(udid) {
            Some(f) => crate::start_lock::acquire(&f.with_extension("lock"), START_TIMEOUT).await?,
            None => None,
        };
        if let Some((address, port)) = shared_helper(udid).await {
            let work = std::env::temp_dir().join(format!("orbit-ios-shared-{}-{udid}", std::process::id()));
            return Ok(Self { port, address, udid: udid.to_string(), simulator, work, _child: None, _in_use });
        }
        let xctestrun = host.xctestrun(&on.kind).await?;
        // A runner left over from a run that was killed would hold the simulator's test slot.
        // On a device, starting a new test session replaces the old one.
        if simulator {
            let _ = crate::simctl::run(&["terminate", udid, RUNNER_BUNDLE], Duration::from_secs(10)).await;
        }
        // A helper left behind by an Orbit that quit or crashed still holds the device's test
        // session, and a second one then fails over and over: end those first.
        reap_orphans(udid).await;
        let port = free_port()?;
        let work = std::env::temp_dir().join(format!("orbit-ios-{}-{udid}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work).map_err(|e| format!("{}: {e}", work.display()))?;
        let log = std::fs::File::create(work.join("xcodebuild.log")).map_err(|e| e.to_string())?;
        let child = Command::new("xcodebuild")
            .arg("test-without-building")
            .arg("-xctestrun")
            .arg(&xctestrun)
            .arg("-destination")
            .arg(format!("id={udid}"))
            .arg("-derivedDataPath")
            .arg(work.join("dd"))
            .arg("-resultBundlePath")
            .arg(work.join("result.xcresult"))
            .env("TEST_RUNNER_ORBIT_PORT", port.to_string())
            .env("TEST_RUNNER_ORBIT_HOST", &on.address)
            // The helper ends itself after this long without requests (Orbit killed outright).
            .env("TEST_RUNNER_ORBIT_IDLE_SECS", IDLE_SECS.to_string())
            // `ORBIT_IOS_WAIT_IDLE=1` keeps XCTest's wait for an idle app (see the helper).
            .env("TEST_RUNNER_ORBIT_IOS_WAIT_IDLE", std::env::var("ORBIT_IOS_WAIT_IDLE").unwrap_or_default())
            .stdin(Stdio::null())
            .stdout(Stdio::from(log.try_clone().map_err(|e| e.to_string())?))
            .stderr(Stdio::from(log))
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| format!("cannot run xcodebuild ({e}); install Xcode"))?;
        let mut runner = Self {
            port,
            address: on.address.clone(),
            udid: udid.to_string(),
            simulator,
            work,
            _child: Some(child),
            _in_use,
        };
        let started = Instant::now();
        loop {
            if let Ok((200, _)) = crate::http::get(&on.address, port, "/ping", Duration::from_secs(2)).await {
                if let Some(f) = share_file(udid) {
                    let _ = f.parent().map(std::fs::create_dir_all);
                    let _ = std::fs::write(f, note(&on.address, port));
                }
                return Ok(runner);
            }
            if let Some(Ok(Some(status))) = runner._child.as_mut().map(Child::try_wait) {
                return Err(format!("the iOS helper exited ({status}) before it was ready: {}", runner.log_tail()));
            }
            // A launch the device refused (untrusted developer, Developer Mode off) is final,
            // but xcodebuild lingers for a while writing its result bundle: say so now.
            let tail = runner.log_tail();
            if tail.starts_with(NOT_TRUSTED) || tail.starts_with("Developer Mode is off") {
                return Err(format!("the iOS helper could not start: {tail}"));
            }
            if started.elapsed() > START_TIMEOUT {
                return Err(format!("the iOS helper was not ready within {START_TIMEOUT:?}: {}", runner.log_tail()));
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
    }

    fn log_tail(&self) -> String {
        let log = std::fs::read_to_string(self.work.join("xcodebuild.log")).unwrap_or_default();
        if log.contains("Developer App Certificate is not trusted") || log.contains("has not been explicitly trusted") {
            return format!(
                "{NOT_TRUSTED}: on the device open Settings > General > VPN & Device Management, tap your Apple Development account, tap Trust, then run again"
            );
        }
        if log.contains("Developer Mode") && log.contains("disabled") {
            return "Developer Mode is off on the device: Settings > Privacy & Security > Developer Mode".into();
        }
        let lines: Vec<&str> = log.lines().filter(|l| !l.trim().is_empty()).collect();
        lines[lines.len().saturating_sub(4)..].join(" | ")
    }

    /// Ask the helper to finish its test, give xcodebuild a moment, then kill what is left.
    pub async fn stop(self) {
        // Another Orbit's helper stays for it.
        if self._child.is_none() {
            return;
        }
        let _ = crate::http::get(&self.address, self.port, "/quit", Duration::from_secs(3)).await;
        let mut me = self;
        if let Some(c) = me._child.as_mut() {
            let _ = tokio::time::timeout(Duration::from_secs(10), c.wait()).await;
        }
        if me.simulator {
            let _ = crate::simctl::run(&["terminate", &me.udid, RUNNER_BUNDLE], Duration::from_secs(10)).await;
        }
    }
}

impl Drop for Runner {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.work);
        // Only the Orbit that started the helper takes its note away.
        if self._child.is_some()
            && let Some(f) = share_file(&self.udid)
            && std::fs::read_to_string(&f).is_ok_and(|t| read_note(&t).is_some_and(|(_, p, _)| p == self.port))
        {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// A port nobody is listening on now. The helper binds it a few seconds later; another program
/// taking it in between is unlikely, and then the start fails with a clear message.
fn free_port() -> Result<u16, String> {
    let l = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| format!("no free local port: {e}"))?;
    l.local_addr().map(|a| a.port()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Mac that was too busy once must not keep simulators from working until Orbit is restarted.
    #[tokio::test]
    async fn a_helper_that_could_not_be_built_is_built_the_next_time() {
        let host = IosHost::new();
        for kind in [BuildFor::Simulator, BuildFor::Device { udid: "A".into(), team: "T".into() }] {
            let busy = host.built_by(&kind, || async { Err("too slow".to_string()) }).await;
            assert_eq!(busy, Err("too slow".to_string()));
            let built = host.built_by(&kind, || async { Ok(PathBuf::from("first")) }).await;
            assert_eq!(built, Ok(PathBuf::from("first")), "{kind:?}");
            let again = host.built_by(&kind, || async { Ok(PathBuf::from("second")) }).await;
            assert_eq!(again, Ok(PathBuf::from("first")), "a good one is built once");
        }
    }

    #[test]
    fn an_expired_profile_means_build_again() {
        // A .mobileprovision is a signed blob with the property list in plain text inside.
        let profile = b"\x30\x82junk<key>ExpirationDate</key>\n\t<date>2026-12-19T07:12:33Z</date>\xff\x00";
        let at = profile_expiry(profile);
        assert_eq!(at, Some(1_797_664_353));
        assert_eq!(profile_expiry(b"no date"), None);
        let dir = std::env::temp_dir().join(format!("orbit-profile-{}", std::process::id()));
        let products = dir.join("dd/Build/Products");
        let app = products.join("Debug-iphoneos/OrbitRunner-Runner.app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(products.join("a.xctestrun"), "").unwrap();
        assert!(find_usable(&dir, 1_797_664_353).is_some(), "a simulator build has no profile");
        std::fs::write(app.join("embedded.mobileprovision"), profile).unwrap();
        assert!(find_usable(&dir, 1_797_664_353 - 24 * 3600).is_some());
        assert!(find_usable(&dir, 1_797_664_353).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn team_ids_are_checked() {
        assert!(is_team_id("AB12CD34EF"));
        assert!(!is_team_id(""));
        assert!(!is_team_id("AB CD"));
        assert!(!is_team_id("../../etc"));
    }

    #[test]
    fn hash_is_stable_and_sensitive() {
        assert_eq!(fnv(&["a", "b"]), fnv(&["a", "b"]));
        assert_ne!(fnv(&["ab", ""]), fnv(&["a", "b"]));
        assert_eq!(fnv(&[]), 0xcbf2_9ce4_8422_2325);
    }

    #[test]
    fn reads_team_from_certificate_subject() {
        let subject = "subject=\n    userId                    = USER000001\n    commonName                = Apple Development: Someone (CERT000001)\n    organizationalUnitName    = AB12CD34EF\n    organizationName          = Some Org\n    countryName               = US\n";
        assert_eq!(parse_subject(subject), Some(("AB12CD34EF".into(), "Some Org".into())));
        assert_eq!(parse_subject("subject=\n    commonName = x\n"), None);
    }

    #[test]
    fn sources_are_embedded() {
        assert!(SWIFT.contains("ORBIT_PORT"));
        assert!(PBXPROJ.contains("com.apple.product-type.bundle.ui-testing"));
        assert!(SCHEME.contains("OrbitRunner.xctest"));
    }
}

/// Orphaned Orbit helpers for `udid`, from `ps -axo pid,ppid,command` output: `xcodebuild
/// test-without-building` with Orbit's own test bundle (`/orbit/ios-runner`) for this device,
/// whose parent is gone (adopted by launchd, ppid 1). Never another tool's xcodebuild, and never
/// a helper whose Orbit is still running.
pub(crate) fn orphans(ps: &str, udid: &str) -> Vec<u32> {
    let dest = format!("id={udid}");
    ps.lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let pid: u32 = it.next()?.parse().ok()?;
            let ppid: u32 = it.next()?.parse().ok()?;
            let cmd: Vec<&str> = it.collect();
            let ours = cmd.first().is_some_and(|c| c.ends_with("/xcodebuild") || *c == "xcodebuild")
                && cmd.contains(&"test-without-building")
                && cmd.iter().any(|a| a.contains("/orbit/ios-runner"))
                && cmd.contains(&dest.as_str());
            (ppid == 1 && ours).then_some(pid)
        })
        .collect()
}

async fn reap_orphans(udid: &str) {
    let Ok(Ok(out)) = tokio::time::timeout(
        Duration::from_secs(5),
        Command::new("ps").args(["-axo", "pid=,ppid=,command="]).kill_on_drop(true).output(),
    )
    .await
    else {
        return;
    };
    let pids = orphans(&String::from_utf8_lossy(&out.stdout), udid);
    for pid in &pids {
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            Command::new("kill").arg(pid.to_string()).kill_on_drop(true).status(),
        )
        .await;
    }
    if !pids.is_empty() {
        // Give the device a moment to release the test session.
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod orphan_tests {
    use super::orphans;

    #[test]
    fn only_orphaned_orbit_helpers_for_the_device() {
        let udid = "00008101-000A1B2C3D4E001E";
        let ps = format!(
            "69009 1 /Applications/Xcode.app/Contents/Developer/usr/bin/xcodebuild test-without-building -xctestrun /Users/u/Library/Caches/orbit/ios-runner-device/x/a.xctestrun -destination id={udid}\n\
             70138 69541 /Applications/Xcode.app/Contents/Developer/usr/bin/xcodebuild test-without-building -xctestrun /Users/u/Library/Caches/orbit/ios-runner-device/x/a.xctestrun -destination id={udid}\n\
             70200 1 /usr/bin/xcodebuild test-without-building -xctestrun /other/tool.xctestrun -destination id={udid}\n\
             70300 1 /usr/bin/xcodebuild test-without-building -xctestrun /Users/u/Library/Caches/orbit/ios-runner/y.xctestrun -destination id=OTHER\n"
        );
        assert_eq!(orphans(&ps, udid), vec![69009]);
    }

    #[test]
    fn a_helper_from_other_code_is_shared_but_noted() {
        assert_eq!(super::read_note(&super::note("127.0.0.1", 8123)), Some(("127.0.0.1".into(), 8123, true)));
        assert_eq!(super::read_note("127.0.0.1 8123\n"), Some(("127.0.0.1".into(), 8123, false)));
        assert_eq!(super::read_note("127.0.0.1 8123 0000000000000000\n"), Some(("127.0.0.1".into(), 8123, false)));
    }
}
