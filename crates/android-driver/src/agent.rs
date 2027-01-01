//! Client for the Orbit on-device agent (`agent/` in the repository, jar embedded here).
//!
//! The agent runs under `app_process` from an `adb shell` that this module starts and keeps
//! open. Requests and responses travel over that shell's stdin and stdout, so there is no port
//! forward to leak: dropping [`AgentConn`] kills adb (`kill_on_drop`), and if this process dies
//! without running destructors the pipe closes and the agent exits on its own.

use std::path::PathBuf;
use std::time::Duration;

use orbit_adb::{Adb, AdbError};
use orbit_core::DeviceId;
use orbit_driver::in_use::{self, InUse, Using};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};

/// The agent, built by `cargo run -p xtask -- build-agent` (reproducible; see agent/README.md).
pub const JAR: &[u8] = include_bytes!("../agent/orbit-agent.jar");
/// `<sha256>  orbit-agent.jar`, written next to the jar by the same task.
const JAR_SHA256: &str = include_str!("../agent/orbit-agent.jar.sha256");

/// Start-up includes a JVM boot and connecting to the accessibility service (~0.6 s measured).
pub const START_TIMEOUT: Duration = Duration::from_secs(20);
/// Responses are never larger than this; anything bigger means the stream is out of step.
const MAX_BODY: usize = 64 * 1024 * 1024;

/// Where the jar lives on the device. The name carries the content hash, so a new Orbit
/// version never runs an old agent, and an unchanged one is not pushed again.
pub fn remote_path() -> String {
    format!("/data/local/tmp/orbit-agent-{}.jar", JAR_SHA256.get(..12).unwrap_or("dev"))
}

#[derive(Debug, thiserror::Error)]
pub enum AgentError {
    #[error("the Orbit agent did not start: {0}")]
    Start(String),
    #[error("lost contact with the Orbit agent: {0}")]
    Io(String),
    #[error("the Orbit agent did not answer within {0:?}")]
    Timeout(Duration),
    /// The agent answered `ERR`: the request was understood and failed on the device.
    #[error("{0}")]
    Remote(String),
}

impl AgentError {
    /// The connection can no longer be trusted (anything but an `ERR` answer).
    pub fn is_broken(&self) -> bool {
        !matches!(self, AgentError::Remote(_))
    }
}

/// The request/response framing, over any pipe.
pub struct Wire<W, R> {
    w: W,
    r: BufReader<R>,
    /// A request was sent and its answer not read to the end.
    unanswered: bool,
}

impl<W: AsyncWrite + Unpin, R: AsyncRead + Unpin> Wire<W, R> {
    pub fn new(w: W, r: R) -> Self {
        Self { w, r: BufReader::new(r), unanswered: false }
    }

    /// Read lines until one that starts with `prefix` (stray output is skipped).
    pub async fn expect_line(&mut self, prefixes: &[&str]) -> Result<String, AgentError> {
        let mut line = String::new();
        loop {
            line.clear();
            let n = self.r.read_line(&mut line).await.map_err(|e| AgentError::Io(e.to_string()))?;
            if n == 0 {
                return Err(AgentError::Io("the agent exited".into()));
            }
            if prefixes.iter().any(|p| line.starts_with(p)) {
                return Ok(line.trim_end().to_string());
            }
        }
    }

    /// Send one request line and read its response body.
    ///
    /// The caller may drop this future at any point. The wire then refuses further requests:
    /// the answer still on its way would be taken for theirs.
    pub async fn request(&mut self, line: &str, timeout: Duration) -> Result<Vec<u8>, AgentError> {
        if std::mem::replace(&mut self.unanswered, true) {
            return Err(AgentError::Io("an earlier request was given up before its answer came".into()));
        }
        let exchange = async {
            self.w.write_all(line.as_bytes()).await.map_err(|e| AgentError::Io(e.to_string()))?;
            self.w.write_all(b"\n").await.map_err(|e| AgentError::Io(e.to_string()))?;
            self.w.flush().await.map_err(|e| AgentError::Io(e.to_string()))?;
            let head = self.expect_line(&["OK ", "ERR "]).await?;
            if let Some(msg) = head.strip_prefix("ERR ") {
                return Err(AgentError::Remote(msg.to_string()));
            }
            let len: usize = head
                .strip_prefix("OK ")
                .and_then(|n| n.trim().parse().ok())
                .filter(|n| *n <= MAX_BODY)
                .ok_or_else(|| AgentError::Io(format!("unexpected response {head:?}")))?;
            let mut body = vec![0; len];
            self.r.read_exact(&mut body).await.map_err(|e| AgentError::Io(e.to_string()))?;
            Ok(body)
        };
        // On timeout the future is dropped mid-exchange; the caller must discard this wire.
        let answer = tokio::time::timeout(timeout, exchange).await.unwrap_or(Err(AgentError::Timeout(timeout)));
        self.unanswered = answer.as_ref().is_err_and(AgentError::is_broken);
        answer
    }
}

/// A running agent on one device.
pub struct AgentConn {
    wire: Wire<ChildStdin, ChildStdout>,
    // Held for `kill_on_drop`.
    _child: Child,
    // Tells other Orbits that this one is connected.
    _in_use: Option<InUse>,
}

impl std::fmt::Debug for AgentConn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AgentConn")
    }
}

/// The program in the jar to start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Program {
    /// Screen reads and input.
    Agent,
    /// Live pictures of the screen, which never wait for a step.
    Pictures,
}

impl AgentConn {
    /// Push the jar if this version is not on the device yet, start it, wait until it is ready.
    pub async fn start(adb: &Adb, serial: &str, program: Program) -> Result<Self, AgentError> {
        tokio::time::timeout(START_TIMEOUT, Self::start_inner(adb, serial, program))
            .await
            .unwrap_or(Err(AgentError::Start(format!("no answer within {START_TIMEOUT:?}"))))
    }

    async fn start_inner(adb: &Adb, serial: &str, program: Program) -> Result<Self, AgentError> {
        let remote = remote_path();
        let present = adb
            .shell(serial, &format!("test -f {remote} && echo present; true"), orbit_adb::SHORT)
            .await
            .map_err(start_err)?;
        if !present.contains("present") {
            push_jar(adb, serial, &remote).await?;
        }
        let cmd = format!("CLASSPATH={remote} app_process / dev.orbit.agent.{program:?}");
        let mut child = adb.spawn(&["-s", serial, "shell", &cmd]).map_err(start_err)?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(AgentError::Start("adb gave no pipes".into()));
        };
        let mut wire = Wire::new(stdin, stdout);
        let first = wire.expect_line(&["READY ", "FAILED "]).await.map_err(|e| AgentError::Start(e.to_string()))?;
        if let Some(reason) = first.strip_prefix("FAILED ") {
            return Err(AgentError::Start(reason.to_string()));
        }
        let _in_use = in_use::hold(&in_use::folder(), &DeviceId::new(serial), Using::Open);
        Ok(Self { wire, _child: child, _in_use })
    }

    pub async fn request(&mut self, line: &str, timeout: Duration) -> Result<Vec<u8>, AgentError> {
        self.wire.request(line, timeout).await
    }

    /// Ask the agent to exit, then kill adb either way.
    pub async fn quit(mut self) {
        let _ = self.wire.request("QUIT", Duration::from_secs(2)).await;
    }
}

/// Shell script: delete `orbit-agent-*.jar` files that no running `app_process` names.
const CLEAN_OLD_JARS: &str = "running=$(ps -A -o ARGS 2>/dev/null | grep -o 'orbit-agent-[0-9a-f]*\\.jar' | sort -u); \
     for f in /data/local/tmp/orbit-agent-*.jar; do [ -e \"$f\" ] || continue; \
     case \"$running\" in *\"${f##*/}\"*) ;; *) rm -f \"$f\";; esac; done";

fn start_err(e: AdbError) -> AgentError {
    AgentError::Start(e.to_string())
}

async fn push_jar(adb: &Adb, serial: &str, remote: &str) -> Result<(), AgentError> {
    // A per-device temp file: two devices starting at once never share it.
    let safe: String = serial.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let local: PathBuf = std::env::temp_dir().join(format!("orbit-agent-{}-{safe}.jar", std::process::id()));
    std::fs::write(&local, JAR).map_err(|e| AgentError::Start(format!("cannot write {}: {e}", local.display())))?;
    // Remove other agent versions, except one a running agent was started from: another
    // Orbit (an older build, a desktop window) may be using this device right now.
    let _ = adb.shell(serial, CLEAN_OLD_JARS, orbit_adb::SHORT).await;
    let pushed = adb.push(serial, &local, remote).await;
    let _ = std::fs::remove_file(&local);
    pushed.map_err(start_err)
}

/// Standard base64, for `TYPE`.
pub use orbit_core::base64;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jar_is_embedded_with_its_hash() {
        assert!(JAR.starts_with(b"PK"), "the agent jar is a zip");
        let hash = JAR_SHA256.split_whitespace().next().unwrap_or("");
        assert_eq!(hash.len(), 64);
        assert!(remote_path().contains(&hash[..12]));
    }

    async fn fake_agent(script: &'static [u8]) -> Wire<tokio::io::DuplexStream, tokio::io::DuplexStream> {
        let (host_w, mut agent_r) = tokio::io::duplex(1024);
        let (mut agent_w, host_r) = tokio::io::duplex(1024);
        tokio::spawn(async move {
            let mut sink = Vec::new();
            let _ = agent_w.write_all(script).await;
            // Then exit: the host sees the end of the stream once the script is read.
            drop(agent_w);
            let _ = agent_r.read_to_end(&mut sink).await;
        });
        Wire::new(host_w, host_r)
    }

    #[tokio::test]
    async fn frames_responses_and_skips_noise() {
        let mut w = fake_agent(b"READY 1\nsome log line\nOK 5\nhello\nERR no window\nOK 0\n").await;
        assert_eq!(w.expect_line(&["READY "]).await.unwrap(), "READY 1");
        assert_eq!(w.request("DUMP", Duration::from_secs(1)).await.unwrap(), b"hello");
        let err = w.request("TAP 1 2", Duration::from_secs(1)).await.unwrap_err();
        assert!(matches!(err, AgentError::Remote(ref m) if m == "no window"));
        assert!(!err.is_broken());
        assert_eq!(w.request("KEY 4", Duration::from_secs(1)).await.unwrap(), b"");
    }

    #[tokio::test]
    async fn exit_and_silence_are_errors() {
        let mut w = fake_agent(b"").await;
        assert!(matches!(w.request("PING", Duration::from_secs(1)).await, Err(AgentError::Io(_))));
        // An agent that never answers.
        let (host_w, _agent_r) = tokio::io::duplex(1024);
        let (_agent_w, host_r) = tokio::io::duplex(1024);
        let mut w = Wire::new(host_w, host_r);
        let err = w.request("DUMP", Duration::from_millis(50)).await.unwrap_err();
        assert!(matches!(err, AgentError::Timeout(_)) && err.is_broken());
    }

    /// A request given up half-way (a cancelled run, a picture that took too long) leaves its
    /// answer in the pipe. The next request must not take it for its own.
    #[tokio::test]
    async fn a_dropped_request_never_answers_the_next_one() {
        let (host_w, _agent_r) = tokio::io::duplex(1024);
        let (mut agent_w, host_r) = tokio::io::duplex(1024);
        let mut w = Wire::new(host_w, host_r);
        let given_up = tokio::time::timeout(Duration::from_millis(20), w.request("SHOT", Duration::from_secs(5))).await;
        assert!(given_up.is_err());
        agent_w.write_all(b"OK 7\npicture").await.unwrap();
        let err = w.request("DUMP", Duration::from_millis(200)).await.unwrap_err();
        assert!(err.is_broken(), "{err}");
    }

    #[tokio::test]
    async fn rejects_a_garbled_length() {
        let mut w = fake_agent(b"OK lots\n").await;
        assert!(matches!(w.request("DUMP", Duration::from_secs(1)).await, Err(AgentError::Io(_))));
    }
}
