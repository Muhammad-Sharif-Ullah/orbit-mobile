//! Filming the screen with Android's own `screenrecord`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use orbit_adb::Adb;
use orbit_core::DeviceId;
use orbit_driver::{DriverError, Film, Result, part_file};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{Child, ChildStdin, ChildStdout};

/// How long a recorder may take to start, and to finish its file.
const START: Duration = Duration::from_secs(10);
const FINISH: Duration = Duration::from_secs(20);
/// A recorder that cannot work says so right away.
const FAILS_WITHIN: Duration = Duration::from_millis(700);

static NEXT: AtomicU32 = AtomicU32::new(0);

/// Runs on the device: records `<base>-1.mp4`, and `-2`, `-3`… where Android stops after three
/// minutes (newer versions have no limit). A line on stdin ends it and keeps the files. The end
/// of stdin (Orbit let go, or is gone) ends it and deletes them. Android may then kill this
/// script first, and only this script: the part in brackets outlives it and does the same.
fn script(base: &str) -> String {
    format!(
        "B={base}; L=180; screenrecord --help 2>&1 | grep -q 'Set to 0' && L=0; n=0; \
         while :; do n=$((n+1)); \
         screenrecord --bit-rate 4000000 --time-limit $L $B-$n.mp4 </dev/null 2>&1 & p=$!; \
         (while kill -0 $$ && kill -0 $p; do sleep 1; done; \
         kill -0 $$ || {{ kill -INT $p; sleep 2; rm -f $B-*.mp4; }}) </dev/null >/dev/null 2>&1 & \
         echo part $n; \
         while kill -0 $p 2>/dev/null; do read -t 1 x 2>/dev/null; r=$?; \
         if [ $r -le 1 ]; then kill -INT $p; wait $p; [ $r -eq 1 ] && rm -f $B-*.mp4; echo end $n; exit 0; fi; \
         done; wait $p || {{ rm -f $B-$n.mp4; echo failed; exit 1; }}; done"
    )
}

#[derive(Debug, PartialEq, Eq)]
enum Said {
    Part(usize),
    End(usize),
    Failed,
    Other,
}

fn parse(line: &str) -> Said {
    let line = line.trim();
    let number = |prefix: &str| line.strip_prefix(prefix).and_then(|n| n.parse().ok());
    if let Some(n) = number("part ") {
        Said::Part(n)
    } else if let Some(n) = number("end ") {
        Said::End(n)
    } else if line == "failed" {
        Said::Failed
    } else {
        Said::Other
    }
}

pub(crate) struct AndroidFilm {
    adb: Adb,
    id: DeviceId,
    base: String,
    /// Killed on drop: the device then sees the end of stdin and cleans up.
    child: Child,
    stdin: ChildStdin,
    lines: Lines<BufReader<ChildStdout>>,
}

fn failed(id: &DeviceId, detail: impl Into<String>) -> DriverError {
    DriverError::Command { device: id.clone(), op: "video".into(), detail: detail.into() }
}

pub(crate) async fn start(adb: &Adb, id: &DeviceId) -> Result<AndroidFilm> {
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let base = format!("/data/local/tmp/orbit-video-{}-{n}", std::process::id());
    let mut child = adb.spawn(&["-s", id.as_str(), "shell", &script(&base)]).map_err(|e| failed(id, e.to_string()))?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return Err(failed(id, "adb gave no connection to the recorder; try again"));
    };
    let mut film =
        AndroidFilm { adb: adb.clone(), id: id.clone(), base, child, stdin, lines: BufReader::new(stdout).lines() };
    let mut why = String::new();
    let mut wait = START;
    loop {
        match tokio::time::timeout(wait, film.lines.next_line()).await {
            Ok(Ok(Some(l))) => match parse(&l) {
                Said::Part(_) => wait = FAILS_WITHIN,
                Said::Failed => break,
                Said::End(_) => {}
                Said::Other => why = l.trim().to_string(),
            },
            // Quiet after the start: it records.
            Err(_) if wait == FAILS_WITHIN => return Ok(film),
            Err(_) => {
                why = "it did not start in time".into();
                break;
            }
            Ok(_) => break,
        }
    }
    Err(failed(
        id,
        format!("this device cannot record its screen ({why}); run `adb shell screenrecord /sdcard/t.mp4` to see why"),
    ))
}

#[async_trait]
impl Film for AndroidFilm {
    async fn save(mut self: Box<Self>, to: &Path) -> Result<Vec<PathBuf>> {
        // It may have ended by itself; what it recorded until then is still there.
        let _ = self.stdin.write_all(b"stop\n").await;
        let _ = self.stdin.flush().await;
        let mut parts = 1;
        let read = async {
            while let Ok(Some(l)) = self.lines.next_line().await {
                match parse(&l) {
                    Said::Part(n) => parts = n,
                    Said::End(n) => {
                        parts = n;
                        break;
                    }
                    // The part that failed is gone.
                    Said::Failed => {
                        parts -= 1;
                        break;
                    }
                    Said::Other => {}
                }
            }
        };
        let ended = tokio::time::timeout(FINISH, read).await.is_ok();
        let mut files = Vec::new();
        let mut result = if ended { Ok(()) } else { Err(failed(&self.id, "the recorder did not stop; try again")) };
        for n in 1..=parts {
            if result.is_err() {
                break;
            }
            let file = part_file(to, n);
            match self.adb.pull(self.id.as_str(), &format!("{}-{n}.mp4", self.base), &file).await {
                Ok(()) => files.push(file),
                Err(e) => result = Err(failed(&self.id, format!("the video could not be copied from the device: {e}"))),
            }
        }
        let _ = self.adb.shell(self.id.as_str(), &format!("rm -f {}-*.mp4", self.base), FINISH).await;
        let _ = self.child.start_kill();
        result.and_then(|()| {
            if files.is_empty() { Err(failed(&self.id, "the recorder stopped early; try again")) } else { Ok(files) }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recorder_says_what_it_does() {
        assert_eq!(parse("part 2\r"), Said::Part(2));
        assert_eq!(parse("end 3"), Said::End(3));
        assert_eq!(parse("failed"), Said::Failed);
        assert_eq!(parse("ERROR: unable to configure video/avc codec"), Said::Other);
    }

    #[test]
    fn files_stay_in_orbits_own_names() {
        let s = script("/data/local/tmp/orbit-video-1-2");
        assert!(s.contains("B=/data/local/tmp/orbit-video-1-2;") && s.contains("rm -f $B-*.mp4"), "{s}");
        assert!(s.contains("{ rm -f $B-$n.mp4; echo failed; exit 1; }"), "{s}");
    }
}
