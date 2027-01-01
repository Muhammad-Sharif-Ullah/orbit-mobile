//! Run reports.
//!
//! - **JSON** (`report.json`): the full result, versioned (`"schema": "orbit.report.v1"`), for
//!   tools and dashboards.
//! - **JUnit XML** (`junit.xml`): one `<testsuite>` per device and one `<testcase>` per flow (and
//!   data row). Every CI system can read it. A flaky pass is a passing test case with a
//!   `flaky` property and the earlier failures in `<system-out>`, so it is visible but does not
//!   fail the build.
//! - **HTML** (`report.html`): one self-contained page, no scripts or network, that links to the
//!   screenshots next to it.
//!
//! Paths inside reports are relative to the report directory when possible, so the whole
//! directory can be uploaded as a CI artifact and still work.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub use orbit_core::rfc3339;
use orbit_core::secrets::Secrets;
use orbit_core::{FlowStatus, StepStatus};
use orbit_runner::FlowResult;
use orbit_scheduler::{Outcome, Summary, by_device};

pub const JSON_SCHEMA_ID: &str = "orbit.report.v1";

#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    #[error(
        "could not write report {path}: {source}. Check that the directory is writable, or pass another --report-dir"
    )]
    Write { path: PathBuf, source: std::io::Error },
}

/// When the run started (wall clock) and what produced it.
#[derive(Debug, Clone)]
pub struct RunMeta {
    pub started: SystemTime,
    pub tool_version: String,
    pub command: String,
}

impl RunMeta {
    pub fn now(tool_version: &str, command: &str) -> Self {
        Self { started: SystemTime::now(), tool_version: tool_version.into(), command: command.into() }
    }
}

/// Which reports to write.
#[derive(Debug, Clone, Copy, Default)]
pub struct Formats {
    pub json: bool,
    pub junit: bool,
    pub html: bool,
}

impl Formats {
    pub fn all() -> Self {
        Self { json: true, junit: true, html: true }
    }

    /// Parse a comma list: `json,junit,html`.
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut f = Self::default();
        for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
            match part {
                "json" => f.json = true,
                "junit" => f.junit = true,
                "html" => f.html = true,
                "all" => f = Self::all(),
                other => return Err(format!("unknown report format {other:?}; use json, junit, html or all")),
            }
        }
        Ok(f)
    }
}

/// A copy of the run without its secret values. They are taken out before a report is made of it,
/// so that no escaping (`"` in JSON, `<` in HTML) hides them from the search.
fn without_secrets(summary: &Summary, meta: &RunMeta) -> (Summary, RunMeta) {
    let mut secrets = Secrets::default();
    for o in &summary.outcomes {
        secrets.extend(&o.result.secrets);
        for a in &o.attempts {
            secrets.extend(&a.secrets);
        }
    }
    let (mut summary, mut meta) = (summary.clone(), meta.clone());
    if secrets.is_empty() {
        return (summary, meta);
    }
    let hide = |s: &mut String| *s = secrets.hide(s);
    hide(&mut meta.command);
    for r in summary.outcomes.iter_mut().flat_map(|o| o.attempts.iter_mut().chain(std::iter::once(&mut o.result))) {
        hide(&mut r.flow);
        r.row.iter_mut().chain(&mut r.message).for_each(hide);
        for s in &mut r.steps {
            hide(&mut s.label);
            s.message.iter_mut().for_each(hide);
        }
        if let Some(p) = &mut r.perf {
            p.steps.iter_mut().map(|s| &mut s.label).chain(p.leaks.iter_mut().map(|l| &mut l.label)).for_each(hide);
        }
    }
    (summary, meta)
}

/// Write the chosen reports into `dir`, without the run's secret values. Returns the files written.
pub fn write_all(dir: &Path, summary: &Summary, meta: &RunMeta, formats: Formats) -> Result<Vec<PathBuf>, ReportError> {
    let (summary, meta) = &without_secrets(summary, meta);
    std::fs::create_dir_all(dir).map_err(|source| ReportError::Write { path: dir.to_path_buf(), source })?;
    let mut written = Vec::new();
    let mut put = |name: &str, body: String| -> Result<(), ReportError> {
        let path = dir.join(name);
        // Write to a temp file, then rename, so a reader never sees half a report.
        let tmp = dir.join(format!(".{name}.tmp"));
        std::fs::write(&tmp, body).map_err(|source| ReportError::Write { path: tmp.clone(), source })?;
        std::fs::rename(&tmp, &path).map_err(|source| ReportError::Write { path: path.clone(), source })?;
        written.push(path);
        Ok(())
    };
    if formats.json {
        put("report.json", json(summary, meta, dir))?;
    }
    if formats.junit {
        put("junit.xml", junit(summary, meta, dir))?;
    }
    if formats.html {
        put("report.html", html(summary, meta, dir))?;
    }
    Ok(written)
}

// ---------------------------------------------------------------------------------------------
// helpers

fn ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

fn secs(d: Duration) -> String {
    format!("{:.3}", d.as_secs_f64())
}

fn rel(path: &Path, base: &Path) -> String {
    let p = match (std::path::absolute(path), std::path::absolute(base)) {
        (Ok(p), Ok(b)) => relative_to(&p, &b).unwrap_or(p),
        _ => path.to_path_buf(),
    };
    p.to_string_lossy().replace('\\', "/")
}

/// A flow file as people know it: relative to the working directory when it is inside it.
fn source_path(path: &Path) -> String {
    let shown = std::env::current_dir()
        .ok()
        .and_then(|cwd| path.strip_prefix(&cwd).ok().map(Path::to_path_buf))
        .unwrap_or_else(|| path.to_path_buf());
    shown.to_string_lossy().replace('\\', "/")
}

fn relative_to(path: &Path, base: &Path) -> Option<PathBuf> {
    let pc: Vec<_> = path.components().collect();
    let bc: Vec<_> = base.components().collect();
    let common = pc.iter().zip(&bc).take_while(|(a, b)| a == b).count();
    if common == 0 {
        return None;
    }
    let mut out = PathBuf::new();
    for _ in common..bc.len() {
        out.push("..");
    }
    for c in &pc[common..] {
        out.push(c);
    }
    Some(out)
}

/// Escape for XML/HTML text and attribute values. Also drops characters XML 1.0 forbids
/// (control characters other than tab/newline/CR), which device text can contain.
pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => out.push('\u{FFFD}'),
            c => out.push(c),
        }
    }
    out
}

fn case_name(r: &FlowResult) -> String {
    match &r.row {
        Some(row) => format!("{} [{row}]", r.flow),
        None => r.flow.clone(),
    }
}

fn step_status(s: StepStatus) -> &'static str {
    match s {
        StepStatus::Passed => "passed",
        StepStatus::Failed => "failed",
        StepStatus::Warned => "warned",
        StepStatus::Skipped => "skipped",
        StepStatus::Error => "error",
        StepStatus::Cancelled => "cancelled",
    }
}

fn counts(summary: &Summary) -> [(FlowStatus, usize); 6] {
    [
        FlowStatus::Passed,
        FlowStatus::Flaky,
        FlowStatus::Failed,
        FlowStatus::Error,
        FlowStatus::Skipped,
        FlowStatus::Cancelled,
    ]
    .map(|s| (s, summary.count(s)))
}

// ---------------------------------------------------------------------------------------------
// JSON

fn result_json(r: &FlowResult, dir: &Path) -> serde_json::Value {
    serde_json::json!({
        "job": r.job,
        "device": r.device.as_str(),
        "flow": r.flow,
        "file": source_path(&r.path),
        "row": r.row,
        "status": r.status.label(),
        "message": r.message,
        "duration_ms": ms(r.duration),
        "metrics": {
            "hierarchy_reads": r.metrics.hierarchy_reads,
            "hierarchy_ms": ms(r.metrics.hierarchy_time),
            "actions": r.metrics.actions,
            "action_ms": ms(r.metrics.action_time),
        },
        "steps": r.steps.iter().map(|s| serde_json::json!({
            "path": s.path,
            "label": s.label,
            "depth": s.depth,
            "status": step_status(s.status),
            "started_ms": ms(s.started),
            "duration_ms": ms(s.duration),
            "message": s.message,
            "screenshot": s.screenshot.as_ref().map(|p| rel(p, dir)),
        })).collect::<Vec<_>>(),
        "artifacts": r.artifacts.iter().map(|p| rel(p, dir)).collect::<Vec<_>>(),
        "perf": r.perf,
    })
}

pub fn json(summary: &Summary, meta: &RunMeta, dir: &Path) -> String {
    let mut totals = serde_json::Map::new();
    for (s, n) in counts(summary) {
        totals.insert(s.label().into(), n.into());
    }
    let v = serde_json::json!({
        "schema": JSON_SCHEMA_ID,
        "tool": { "name": "orbit", "version": meta.tool_version },
        "command": meta.command,
        "started": rfc3339(meta.started),
        "duration_ms": ms(summary.duration),
        "exit_code": summary.exit_code(),
        "totals": totals,
        "devices": summary.devices.iter().map(|d| serde_json::json!({
            "id": d.id.as_str(),
            "platform": format!("{:?}", d.platform).to_lowercase(),
            "name": d.name,
            "model": d.model,
            "os_version": d.os_version,
            "emulator": d.is_emulator,
        })).collect::<Vec<_>>(),
        "results": summary.outcomes.iter().map(|o: &Outcome| {
            let mut r = result_json(&o.result, dir);
            if o.attempts.len() > 1
                && let Some(obj) = r.as_object_mut()
            {
                obj.insert("attempts".into(), o.attempts.iter().map(|a| serde_json::json!({
                    "device": a.device.as_str(),
                    "status": a.status.label(),
                    "message": a.message,
                    "duration_ms": ms(a.duration),
                })).collect::<Vec<_>>().into());
            }
            r
        }).collect::<Vec<_>>(),
    });
    let mut s = serde_json::to_string_pretty(&v).unwrap_or_else(|_| "{}".into());
    s.push('\n');
    s
}

// ---------------------------------------------------------------------------------------------
// JUnit

pub fn junit(summary: &Summary, meta: &RunMeta, dir: &Path) -> String {
    let mut x = String::new();
    let fails = summary.count(FlowStatus::Failed);
    let errors = summary.count(FlowStatus::Error);
    let skipped = summary.count(FlowStatus::Skipped) + summary.count(FlowStatus::Cancelled);
    let _ = writeln!(x, r#"<?xml version="1.0" encoding="UTF-8"?>"#);
    let _ = writeln!(
        x,
        r#"<testsuites name="orbit" tests="{}" failures="{fails}" errors="{errors}" skipped="{skipped}" time="{}" timestamp="{}">"#,
        summary.outcomes.len(),
        secs(summary.duration),
        rfc3339(meta.started)
    );
    for (device, outcomes) in by_device(&summary.outcomes) {
        let n = |s: FlowStatus| outcomes.iter().filter(|o| o.result.status == s).count();
        let time: Duration = outcomes.iter().map(|o| o.result.duration).sum();
        let _ = writeln!(
            x,
            r#"  <testsuite name="{}" tests="{}" failures="{}" errors="{}" skipped="{}" time="{}" timestamp="{}">"#,
            escape(device.as_str()),
            outcomes.len(),
            n(FlowStatus::Failed),
            n(FlowStatus::Error),
            n(FlowStatus::Skipped) + n(FlowStatus::Cancelled),
            secs(time),
            rfc3339(meta.started)
        );
        for o in outcomes {
            let r = &o.result;
            let _ = writeln!(
                x,
                r#"    <testcase name="{}" classname="{}" file="{}" time="{}">"#,
                escape(&case_name(r)),
                escape(&format!("orbit.{}", device.as_str())),
                escape(&source_path(&r.path)),
                secs(r.duration)
            );
            let msg = r.message.clone().unwrap_or_default();
            let failing_step =
                r.steps.iter().rev().find(|s| matches!(s.status, StepStatus::Failed | StepStatus::Error));
            let detail = match failing_step {
                Some(s) => format!("step {} ({}): {}", s.path, s.label, s.message.as_deref().unwrap_or(&msg)),
                None => msg.clone(),
            };
            match r.status {
                FlowStatus::Failed => {
                    let _ = writeln!(
                        x,
                        r#"      <failure message="{}" type="failure">{}</failure>"#,
                        escape(&msg),
                        escape(&detail)
                    );
                }
                FlowStatus::Error => {
                    let _ = writeln!(
                        x,
                        r#"      <error message="{}" type="infrastructure">{}</error>"#,
                        escape(&msg),
                        escape(&detail)
                    );
                }
                FlowStatus::Skipped | FlowStatus::Cancelled => {
                    let _ = writeln!(x, r#"      <skipped message="{}"/>"#, escape(&msg));
                }
                FlowStatus::Flaky => {
                    let _ = writeln!(x, r#"      <properties><property name="flaky" value="true"/></properties>"#);
                }
                FlowStatus::Passed => {}
            }
            let mut out = String::new();
            if o.attempts.len() > 1 {
                for (i, a) in o.attempts.iter().enumerate() {
                    let _ = writeln!(
                        out,
                        "attempt {} on {}: {}{}",
                        i + 1,
                        a.device,
                        a.status.label(),
                        a.message.as_deref().map(|m| format!(" - {m}")).unwrap_or_default()
                    );
                }
            }
            for p in &r.artifacts {
                // The de-facto attachment convention understood by Jenkins and GitLab.
                let _ = writeln!(out, "[[ATTACHMENT|{}]]", rel(p, dir));
            }
            if !out.is_empty() {
                let _ = writeln!(x, "      <system-out>{}</system-out>", escape(&out));
            }
            let _ = writeln!(x, "    </testcase>");
        }
        let _ = writeln!(x, "  </testsuite>");
    }
    let _ = writeln!(x, "</testsuites>");
    x
}

// ---------------------------------------------------------------------------------------------
// HTML

const CSS: &str = r#"
:root{--bg:#fff;--fg:#1d1f23;--mute:#6b7280;--line:#e5e7eb;--card:#f8fafc;
--pass:#15803d;--fail:#b91c1c;--flaky:#b45309;--err:#7c3aed;--skip:#6b7280}
@media (prefers-color-scheme:dark){:root{--bg:#111316;--fg:#e6e8eb;--mute:#9aa1ab;--line:#2a2f36;--card:#181b20;
--pass:#4ade80;--fail:#f87171;--flaky:#fbbf24;--err:#c4b5fd;--skip:#9aa1ab}}
*{box-sizing:border-box}body{margin:0;font:14px/1.5 system-ui,-apple-system,Segoe UI,sans-serif;background:var(--bg);color:var(--fg)}
main{max-width:1100px;margin:0 auto;padding:24px}h1{font-size:20px;margin:0 0 4px}.mute{color:var(--mute)}
.totals{display:flex;gap:12px;flex-wrap:wrap;margin:16px 0 24px}.tile{background:var(--card);border:1px solid var(--line);border-radius:8px;padding:10px 14px;min-width:96px}
.tile b{display:block;font-size:22px;font-variant-numeric:tabular-nums}
.s-passed{color:var(--pass)}.s-failed{color:var(--fail)}.s-flaky,.s-warned{color:var(--flaky)}.s-error{color:var(--err)}.s-skipped,.s-cancelled{color:var(--skip)}
.perf{margin:6px 14px 10px;font-size:13px}.perf ul{margin:6px 0 0;padding-left:18px}.perf .spark{display:block;width:100%;height:40px;color:var(--accent,#3b82f6);margin-top:6px}.film{display:inline-block;margin:10px 14px;font-size:12px}.film video{display:block;max-height:420px;max-width:100%;border-radius:8px;background:#000;margin-bottom:4px}details{border:1px solid var(--line);border-radius:8px;margin:8px 0;background:var(--card)}summary{cursor:pointer;padding:10px 14px;display:flex;gap:12px;align-items:baseline}
summary .name{font-weight:600;flex:1}.badge{font-size:12px;font-weight:600;text-transform:uppercase;letter-spacing:.03em}
.msg{margin:0 14px 10px;padding:8px 10px;border-left:3px solid var(--fail);background:var(--bg);white-space:pre-wrap;font-family:ui-monospace,Menlo,monospace;font-size:12px}
table{width:100%;border-collapse:collapse;font-size:13px}td,th{text-align:left;padding:4px 14px;border-top:1px solid var(--line);vertical-align:top}
th{font-weight:600;color:var(--mute)}td.num{text-align:right;font-variant-numeric:tabular-nums;white-space:nowrap}
img.shot{max-width:240px;border:1px solid var(--line);border-radius:6px;margin-top:6px}h2{font-size:16px;margin:28px 0 8px}
"#;

pub fn html(summary: &Summary, meta: &RunMeta, dir: &Path) -> String {
    let mut h = String::new();
    let overall = match summary.exit_code() {
        0 => ("passed", "s-passed"),
        1 => ("failed", "s-failed"),
        _ => ("error", "s-error"),
    };
    let _ = write!(
        h,
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>Orbit report: {}</title><style>{CSS}</style></head><body><main>",
        overall.0
    );
    let _ = write!(
        h,
        "<h1>Orbit run <span class=\"{}\">{}</span></h1><div class=\"mute\">{} · {} · {} device(s) · orbit {}</div>",
        overall.1,
        overall.0,
        rfc3339(meta.started),
        orbit_core::format_duration(summary.duration),
        summary.devices.len(),
        escape(&meta.tool_version)
    );
    h.push_str("<div class=\"totals\">");
    for (s, n) in counts(summary) {
        if n == 0 && !matches!(s, FlowStatus::Passed | FlowStatus::Failed) {
            continue;
        }
        let _ = write!(h, "<div class=\"tile\"><b class=\"s-{0}\">{n}</b>{0}</div>", s.label());
    }
    h.push_str("</div>");

    for (device, outcomes) in by_device(&summary.outcomes) {
        let info = summary.devices.iter().find(|d| d.id == device);
        let title = match info {
            Some(d) => format!(
                "{} <span class=\"mute\">{} · {} {}</span>",
                escape(device.as_str()),
                escape(&d.name),
                format!("{:?}", d.platform).to_lowercase(),
                escape(&d.os_version)
            ),
            None => escape(device.as_str()),
        };
        let _ = write!(h, "<h2>{title}</h2>");
        for o in outcomes {
            let r = &o.result;
            let open = if r.status.is_ok() { "" } else { " open" };
            let _ = write!(
                h,
                "<details{open}><summary><span class=\"name\">{}</span><span class=\"badge s-{1}\">{1}</span><span class=\"mute\">{2}</span></summary>",
                escape(&case_name(r)),
                r.status.label(),
                orbit_core::format_duration(r.duration)
            );
            if let Some(m) = &r.message {
                let _ = write!(h, "<div class=\"msg\">{}</div>", escape(m));
            }
            if o.attempts.len() > 1 {
                h.push_str("<div class=\"mute\" style=\"margin:0 14px 8px\">");
                for (i, a) in o.attempts.iter().enumerate() {
                    let _ = write!(
                        h,
                        "attempt {} on {}: <span class=\"s-{2}\">{2}</span><br>",
                        i + 1,
                        escape(a.device.as_str()),
                        a.status.label()
                    );
                }
                h.push_str("</div>");
            }
            if !r.steps.is_empty() {
                h.push_str("<table><tr><th>#</th><th>step</th><th>status</th><th class=\"num\">time</th></tr>");
                for s in &r.steps {
                    let indent = s.depth * 16;
                    let _ = write!(
                        h,
                        "<tr><td class=\"mute\">{}</td><td style=\"padding-left:{}px\">{}",
                        escape(&s.path),
                        14 + indent,
                        escape(&s.label)
                    );
                    if let Some(m) = &s.message
                        && s.status != StepStatus::Passed
                    {
                        let _ = write!(h, "<div class=\"mute\">{}</div>", escape(m));
                    }
                    if let Some(p) = &s.screenshot {
                        let src = escape(&rel(p, dir));
                        let _ = write!(
                            h,
                            "<a href=\"{src}\"><img class=\"shot\" src=\"{src}\" alt=\"screenshot at failure\" loading=\"lazy\"></a>"
                        );
                    }
                    let _ = write!(
                        h,
                        "</td><td class=\"s-{0}\">{0}</td><td class=\"num\">{1}</td></tr>",
                        step_status(s.status),
                        orbit_core::format_duration(s.duration)
                    );
                }
                h.push_str("</table>");
            }
            for p in r.artifacts.iter().filter(|p| p.extension().is_some_and(|e| e == "mp4")) {
                let src = escape(&rel(p, dir));
                let name = escape(&p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                let _ = write!(
                    h,
                    "<figure class=\"film\"><video src=\"{src}\" controls preload=\"metadata\"></video><figcaption><a href=\"{src}\">{name}</a></figcaption></figure>"
                );
            }
            if let Some(p) = &r.perf {
                perf_html(&mut h, p);
            }
            let m = &r.metrics;
            let _ = write!(
                h,
                "<div class=\"mute\" style=\"padding:6px 14px 10px;font-size:12px\">{} screen reads ({}), {} actions ({})</div></details>",
                m.hierarchy_reads,
                orbit_core::format_duration(m.hierarchy_time),
                m.actions,
                orbit_core::format_duration(m.action_time)
            );
        }
    }
    let _ =
        writeln!(h, "<p class=\"mute\" style=\"margin-top:32px\">{}</p></main></body></html>", escape(&meta.command));
    h
}

/// Memory over time as a small line, and the findings under it.
fn perf_html(h: &mut String, p: &orbit_runner::perf::PerfSummary) {
    use orbit_runner::perf::{mb, step_cost};
    let totals = p.totals();
    let totals = if totals.is_empty() { "not measured".to_string() } else { totals.join(" · ") };
    let _ = write!(h, "<div class=\"perf\"><b>Performance</b> · {}", escape(&totals));
    // A reading without memory leaves no dip: the line goes on to the next one.
    let memory: Vec<(u64, u64)> = p.samples.iter().filter_map(|s| Some((s.at_ms, s.memory?))).collect();
    if memory.len() > 1 {
        let (lo, hi) = memory.iter().fold((u64::MAX, 0), |(lo, hi), (_, m)| (lo.min(*m), hi.max(*m)));
        let span = (hi - lo).max(1) as f64;
        let last = memory.last().map_or(1, |(at, _)| (*at).max(1)) as f64;
        let points: Vec<String> = memory
            .iter()
            .map(|(at, m)| format!("{:.1},{:.1}", *at as f64 / last * 600.0, 38.0 - (m - lo) as f64 / span * 34.0))
            .collect();
        let _ = write!(
            h,
            "<svg viewBox=\"0 0 600 40\" preserveAspectRatio=\"none\" class=\"spark\"><title>memory over the run</title><polyline fill=\"none\" stroke=\"currentColor\" stroke-width=\"1.5\" vector-effect=\"non-scaling-stroke\" points=\"{}\"/></svg>",
            points.join(" ")
        );
    }
    let mut items = Vec::new();
    for l in &p.leaks {
        items.push(format!(
            "<li class=\"s-failed\">Possible leak: step {} {} grew {} on each of {} passes</li>",
            escape(&l.path),
            escape(&l.label),
            mb(l.per_pass),
            l.passes
        ));
    }
    for (title, list) in [
        ("Slowest", p.slowest(3)),
        ("Most memory", p.memory_growth(3)),
        ("Most data", p.heaviest_data(3)),
        ("Slow frames", p.jankiest(3)),
    ] {
        if !list.is_empty() {
            let steps: Vec<String> = list
                .iter()
                .map(|s| format!("{} {} ({})", escape(&s.path), escape(&s.label), escape(&step_cost(s))))
                .collect();
            items.push(format!("<li>{title}: {}</li>", steps.join("; ")));
        }
    }
    for m in &p.missing {
        items.push(format!("<li class=\"mute\">Not measured: {}</li>", escape(m)));
    }
    let _ = write!(h, "<ul>{}</ul></div>", items.concat());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_total_is_not_printed_and_is_null() {
        let p = orbit_runner::perf::PerfSummary { memory_start: Some(1 << 20), ..Default::default() };
        let mut h = String::new();
        perf_html(&mut h, &p);
        assert!(h.contains("not measured") && !h.contains("CPU") && !h.contains("data"), "{h}");
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(
            (&v["bytes_in"], &v["janky"], &v["cpu_peak"]),
            (&serde_json::Value::Null, &serde_json::Value::Null, &serde_json::Value::Null)
        );
    }

    #[test]
    fn escaping_handles_markup_and_control_chars() {
        assert_eq!(escape("<a href=\"x\">&'</a>"), "&lt;a href=&quot;x&quot;&gt;&amp;&#39;&lt;/a&gt;");
        assert_eq!(escape("a\u{1}b\tc"), "a\u{FFFD}b\tc");
    }

    #[test]
    fn relative_paths() {
        assert_eq!(relative_to(Path::new("/a/b/c.png"), Path::new("/a/r")), Some(PathBuf::from("../b/c.png")));
        assert_eq!(relative_to(Path::new("/a/r/x.png"), Path::new("/a/r")), Some(PathBuf::from("x.png")));
    }

    #[test]
    fn formats_parse() {
        let f = Formats::parse("json, junit").unwrap();
        assert!(f.json && f.junit && !f.html);
        assert!(Formats::parse("xml").is_err());
    }
}
