//! `orbit bench`: how fast screen reads and taps are on each device, alone and in parallel.
//!
//! Every device is measured in its own task at the same time, so the totals show how the
//! engine scales with more devices. `--compare` measures Android devices a second time without
//! the on-device agent (uiautomator + `input`) for before/after numbers.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use orbit_adb::Adb;
use orbit_android::AndroidDriver;
use orbit_core::Point;
use orbit_driver::{Driver, LaunchOptions};
use orbit_mock::{Faults, MockDevice};

use crate::ui::Ui;
use crate::{EXIT_INFRA, EXIT_PASS};

#[derive(Debug, clap::Args)]
pub struct BenchArgs {
    /// Devices to measure (repeat the flag; default: every online Android device).
    #[arg(long = "device", short = 'd')]
    pub devices: Vec<String>,
    /// Measure simulated devices running this mock app instead (engine overhead; no phone).
    #[arg(long)]
    pub mock: Option<PathBuf>,
    /// How many simulated devices; a list like 1,2,4,8 runs one round per count.
    #[arg(long, default_value = "1", value_delimiter = ',')]
    pub mock_devices: Vec<usize>,
    /// Delay added to every simulated device call, e.g. 20ms.
    #[arg(long, default_value = "0ms")]
    pub mock_latency: String,
    /// Screen reads per device.
    #[arg(long, default_value_t = 20)]
    pub reads: usize,
    /// Also time taps at this point, "x,y" in device pixels. Pick a spot where a tap does
    /// nothing (for example a plain title), because every tap really happens.
    #[arg(long)]
    pub tap: Option<String>,
    /// Taps per device (with --tap).
    #[arg(long, default_value_t = 20)]
    pub taps: usize,
    /// Start this app first (fresh), so the screen is known, and stop it at the end.
    #[arg(long)]
    pub app: Option<String>,
    /// Android: measure again without the agent, for before/after numbers.
    #[arg(long)]
    pub compare: bool,
    /// Print the results as one JSON object.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Default)]
struct Spread {
    samples: Vec<Duration>,
}

impl Spread {
    fn push(&mut self, d: Duration) {
        self.samples.push(d);
    }

    fn pct(&self, p: f64) -> Duration {
        let mut v = self.samples.clone();
        v.sort();
        if v.is_empty() {
            return Duration::ZERO;
        }
        let i = ((v.len() - 1) as f64 * p).round() as usize;
        v[i.min(v.len() - 1)]
    }

    fn json(&self) -> String {
        format!(
            "{{\"n\":{},\"min_ms\":{:.1},\"p50_ms\":{:.1},\"p95_ms\":{:.1},\"max_ms\":{:.1}}}",
            self.samples.len(),
            ms(self.pct(0.0)),
            ms(self.pct(0.5)),
            ms(self.pct(0.95)),
            ms(self.pct(1.0))
        )
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

#[derive(Debug)]
struct Measured {
    device: String,
    mode: &'static str,
    first_read: Duration,
    reads: Spread,
    taps: Spread,
    error: Option<String>,
}

struct Target {
    name: String,
    mode: &'static str,
    driver: Arc<dyn Driver>,
}

async fn measure(t: &Target, args: &BenchArgs, tap: Option<Point>) -> Measured {
    let mut m = Measured {
        device: t.name.clone(),
        mode: t.mode,
        first_read: Duration::ZERO,
        reads: Spread::default(),
        taps: Spread::default(),
        error: None,
    };
    let run = async {
        if let Some(app) = &args.app {
            t.driver.launch_app(app, &LaunchOptions { stop_first: true, ..LaunchOptions::default() }).await?;
        }
        // The first read includes starting the agent (and pushing it, once per version).
        let s = Instant::now();
        t.driver.hierarchy().await?;
        m.first_read = s.elapsed();
        for _ in 0..args.reads {
            let s = Instant::now();
            t.driver.hierarchy().await?;
            m.reads.push(s.elapsed());
        }
        if let Some(p) = tap {
            for _ in 0..args.taps {
                let s = Instant::now();
                t.driver.tap(p).await?;
                m.taps.push(s.elapsed());
            }
        }
        if let Some(app) = &args.app {
            t.driver.stop_app(app).await?;
        }
        // The agent reads without waiting for idle; uiautomator does. If the agent was asked
        // for and reads still come pre-settled, it fell back: say so rather than mislabel.
        if t.mode == "agent" && t.driver.hierarchy_is_settled() && t.driver.platform() == orbit_core::Platform::Android
        {
            m.error = Some("the agent did not run, so these are uiautomator numbers (see `orbit doctor`)".into());
        }
        Ok::<(), orbit_driver::DriverError>(())
    };
    if let Err(e) = run.await {
        m.error = Some(e.to_string());
    }
    let _ = t.driver.close().await;
    m
}

fn parse_point(s: &str) -> anyhow::Result<Point> {
    let (x, y) = s.split_once(',').context("--tap takes \"x,y\", e.g. --tap 540,300")?;
    Ok(Point::new(
        x.trim().parse().context("--tap: x is not a whole number")?,
        y.trim().parse().context("--tap: y is not a whole number")?,
    ))
}

/// One round: every target at once. Targets on the same device run one after the other.
async fn round(targets: Vec<Target>, args: &BenchArgs, tap: Option<Point>) -> (Vec<Measured>, Duration) {
    let started = Instant::now();
    let mut by_device: Vec<Vec<Target>> = Vec::new();
    for t in targets {
        match by_device.iter_mut().find(|g| g[0].name == t.name) {
            Some(g) => g.push(t),
            None => by_device.push(vec![t]),
        }
    }
    let results = futures_join(by_device.into_iter().map(|group| async move {
        let mut out = Vec::new();
        for t in &group {
            out.push(measure(t, args, tap).await);
        }
        out
    }))
    .await;
    (results.into_iter().flatten().collect(), started.elapsed())
}

/// Await all futures concurrently on this task (no spawn: they borrow `args`).
async fn futures_join<F: std::future::Future>(futs: impl Iterator<Item = F>) -> Vec<F::Output> {
    let mut futs: Vec<_> = futs.map(Box::pin).collect();
    let mut out: Vec<Option<F::Output>> = (0..futs.len()).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (i, f) in futs.iter_mut().enumerate() {
            if out[i].is_none() {
                match f.as_mut().poll(cx) {
                    std::task::Poll::Ready(v) => out[i] = Some(v),
                    std::task::Poll::Pending => pending = true,
                }
            }
        }
        if pending { std::task::Poll::Pending } else { std::task::Poll::Ready(()) }
    })
    .await;
    out.into_iter().flatten().collect()
}

pub async fn bench(args: BenchArgs, ui: Ui) -> anyhow::Result<u8> {
    let tap = args.tap.as_deref().map(parse_point).transpose()?;
    let mut rounds: Vec<(usize, Vec<Measured>, Duration)> = Vec::new();
    if let Some(spec) = &args.mock {
        let latency =
            orbit_core::parse_duration(&args.mock_latency).map_err(|e| anyhow::anyhow!("--mock-latency: {e}"))?;
        for &n in &args.mock_devices {
            let mut targets = Vec::new();
            for i in 1..=n.max(1) {
                let dev = MockDevice::from_spec(&format!("mock-{i}"), spec)
                    .with_context(|| format!("loading mock app {}", spec.display()))?
                    .with_faults(Faults { latency, ..Faults::default() });
                targets.push(Target { name: format!("mock-{i}"), mode: "mock", driver: Arc::new(dev) });
            }
            let (m, wall) = round(targets, &args, tap).await;
            rounds.push((n.max(1), m, wall));
        }
    } else {
        let adb = Adb::discover().context("adb is needed for Android devices (see `orbit doctor`)")?;
        let _ = adb.start_server().await;
        let serials: Vec<String> = if args.devices.is_empty() {
            adb.devices()
                .await
                .context("listing devices")?
                .into_iter()
                .filter(|d| d.status.is_online())
                .map(|d| d.serial)
                .collect()
        } else {
            args.devices.clone()
        };
        if serials.is_empty() {
            bail!("no online Android device: connect one, or measure simulated devices with --mock");
        }
        let mut targets = Vec::new();
        let sims = crate::devices::booted_simulators().await;
        let host = Arc::new(orbit_ios::IosHost::new());
        for s in &serials {
            if let Some(sim) = crate::devices::find_simulator(&sims, s) {
                let driver = Arc::new(orbit_ios::IosDriver::new(Arc::clone(&host), sim.clone()));
                targets.push(Target { name: s.clone(), mode: "xctest", driver });
                continue;
            }
            if let Some(why) = crate::ios_setup::why_not_ready(s).await {
                bail!("{why}");
            }
            targets.push(Target {
                name: s.clone(),
                mode: "agent",
                driver: Arc::new(AndroidDriver::with_agent(adb.clone(), s, true)),
            });
            if args.compare {
                targets.push(Target {
                    name: s.clone(),
                    mode: "uiautomator",
                    driver: Arc::new(AndroidDriver::with_agent(adb.clone(), s, false)),
                });
            }
        }
        let (m, wall) = round(targets, &args, tap).await;
        rounds.push((serials.len(), m, wall));
    }

    let failed = rounds.iter().flat_map(|r| &r.1).any(|m| m.error.is_some());
    if args.json {
        let rounds_json: Vec<String> = rounds
            .iter()
            .map(|(n, ms_, wall)| {
                let total_reads: usize = ms_.iter().map(|m| m.reads.samples.len()).sum();
                let entries: Vec<String> = ms_
                    .iter()
                    .map(|m| {
                        format!(
                            "{{\"device\":{},\"mode\":\"{}\",\"first_read_ms\":{:.1},\"reads\":{},\"taps\":{},\"error\":{}}}",
                            json_str(&m.device),
                            m.mode,
                            ms(m.first_read),
                            m.reads.json(),
                            m.taps.json(),
                            m.error.as_deref().map_or("null".to_string(), json_str)
                        )
                    })
                    .collect();
                format!(
                    "{{\"devices\":{n},\"wall_ms\":{:.1},\"reads_per_s\":{:.1},\"results\":[{}]}}",
                    ms(*wall),
                    total_reads as f64 / wall.as_secs_f64().max(1e-9),
                    entries.join(",")
                )
            })
            .collect();
        println!("{{\"schema\":\"orbit.bench.v1\",\"rounds\":[{}]}}", rounds_json.join(","));
    } else {
        for (n, ms_, wall) in &rounds {
            println!(
                "{:<16} {:<12} {:>11} {:>9} {:>9} {:>9} {:>9}",
                "device", "mode", "first read", "read p50", "read p95", "tap p50", "tap p95"
            );
            for m in ms_ {
                let f = |d: Duration| format!("{:.1} ms", ms(d));
                let has_taps = !m.taps.samples.is_empty();
                println!(
                    "{:<16} {:<12} {:>11} {:>9} {:>9} {:>9} {:>9}",
                    m.device,
                    m.mode,
                    f(m.first_read),
                    f(m.reads.pct(0.5)),
                    f(m.reads.pct(0.95)),
                    if has_taps { f(m.taps.pct(0.5)) } else { "-".into() },
                    if has_taps { f(m.taps.pct(0.95)) } else { "-".into() },
                );
                if let Some(e) = &m.error {
                    println!("  {} {e}", ui.red("error:"));
                }
            }
            let total_reads: usize = ms_.iter().map(|m| m.reads.samples.len()).sum();
            if args.compare {
                // Two modes ran one after the other: a combined rate would mean nothing.
                println!();
                continue;
            }
            println!(
                "{}\n",
                ui.dim(&format!(
                    "{n} device(s) at once: {total_reads} reads in {:.2} s = {:.1} reads/s",
                    wall.as_secs_f64(),
                    total_reads as f64 / wall.as_secs_f64().max(1e-9)
                ))
            );
        }
    }
    Ok(if failed { EXIT_INFRA } else { EXIT_PASS })
}

fn json_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles() {
        let mut s = Spread::default();
        for i in 1..=100 {
            s.push(Duration::from_millis(i));
        }
        assert_eq!(s.pct(0.0), Duration::from_millis(1));
        assert_eq!(s.pct(0.5), Duration::from_millis(51));
        assert_eq!(s.pct(0.95), Duration::from_millis(95));
        assert_eq!(s.pct(1.0), Duration::from_millis(100));
        assert_eq!(Spread::default().pct(0.5), Duration::ZERO);
    }

    #[test]
    fn tap_point() {
        assert_eq!(parse_point("540, 300").unwrap(), Point::new(540, 300));
        assert!(parse_point("540").is_err());
    }
}
