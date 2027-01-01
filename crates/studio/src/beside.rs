//! The open test beside its code while and after it runs on several devices: for every step
//! line, how long it took on each of them.

use orbit_core::{DeviceId, FlowStatus, StepStatus};

use crate::results::compare::{Took, of_view};
use crate::results::{ended, name_key};
use crate::runview::{JobView, RunView};

/// What a step's line says about one device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Beat {
    /// The run there has not come to it yet.
    Waiting,
    Running,
    Done(Took),
    NotRun,
}

/// One column.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    /// Its place in [`RunView::jobs`].
    pub job: usize,
    pub device: DeviceId,
    pub name: String,
    pub short: String,
}

pub struct Beside {
    /// The data row all columns show.
    pub row: Option<String>,
    pub devices: Vec<Column>,
    /// Per device, what each step of the test did.
    beats: Vec<Vec<Beat>>,
    /// Per device, what the steps after those say.
    rest: Vec<Beat>,
}

impl Beside {
    /// The columns for a run of one test, `None` while fewer than two devices ran the same.
    pub fn read(run: &RunView, name: impl Fn(&DeviceId) -> String) -> Option<Self> {
        // Per data row, the last attempt on each device.
        let mut rows: Vec<(&Option<String>, Vec<usize>)> = Vec::new();
        for (i, job) in run.jobs.iter().enumerate() {
            let at = rows.iter().position(|(row, _)| **row == job.row).unwrap_or_else(|| {
                rows.push((&job.row, Vec::new()));
                rows.len() - 1
            });
            let on = &mut rows[at].1;
            on.retain(|j| run.jobs[*j].device != job.device);
            on.push(i);
        }
        rows.retain(|(_, on)| on.len() > 1);
        // What failed is looked for first, else the newest.
        let bad = |on: &[usize]| {
            on.iter().any(|j| matches!(run.jobs[*j].status, Some(FlowStatus::Failed | FlowStatus::Error)))
        };
        let at = rows.iter().position(|(_, on)| bad(on)).or(rows.len().checked_sub(1))?;
        let (row, on) = rows.swap_remove(at);
        let mut devices: Vec<Column> = on
            .into_iter()
            .map(|job| {
                let device = run.jobs[job].device.clone();
                let name = name(&device);
                Column { job, device, short: short(&name).to_string(), name }
            })
            .collect();
        devices.sort_by_cached_key(|d| name_key(&d.name));
        let shorts: Vec<String> = devices.iter().map(|d| d.short.clone()).collect();
        for d in &mut devices {
            if shorts.iter().filter(|s| **s == d.short).count() > 1 {
                d.short.clone_from(&d.name);
            }
        }
        let beats = devices.iter().map(|d| beats(&run.jobs[d.job])).collect();
        let rest = devices.iter().map(|d| if run.jobs[d.job].status.is_none() { Beat::Waiting } else { Beat::NotRun });
        Some(Self { row: row.clone(), rest: rest.collect(), devices, beats })
    }

    /// Step `step` of the file (from 0) on a device.
    pub fn at(&self, step: usize, device: usize) -> &Beat {
        const NONE: &Beat = &Beat::NotRun;
        self.beats.get(device).and_then(|b| b.get(step)).or(self.rest.get(device)).unwrap_or(NONE)
    }

    pub fn failed(&self, step: usize) -> bool {
        (0..self.devices.len()).any(|d| matches!(self.at(step, d), Beat::Done(t) if t.failed()))
    }
}

/// "Pixel 9 emulator" is "Pixel 9" where there is little room.
fn short(name: &str) -> &str {
    [" emulator", " simulator"].iter().find_map(|end| name.strip_suffix(end)).unwrap_or(name)
}

fn beats(job: &JobView) -> Vec<Beat> {
    let ended = job.status.is_some();
    let mut out = Vec::new();
    for t in of_view(job) {
        // A sub-flow's steps and the teardown have no line of their own in the file.
        let Some(at) = t.path.parse::<usize>().ok().and_then(|n| n.checked_sub(1)) else { continue };
        if out.len() <= at {
            out.resize(at + 1, if ended { Beat::NotRun } else { Beat::Waiting });
        }
        out[at] = match t.status {
            None if ended => Beat::NotRun,
            None => Beat::Running,
            Some(StepStatus::Skipped) => Beat::NotRun,
            Some(_) => Beat::Done(t),
        };
    }
    out
}

/// Where a device is, or how the test ended there.
pub fn state(job: &JobView) -> String {
    match (job.status, job.steps.last()) {
        (Some(end), _) => ended(end, job.failed_step().map(|s| s.path.as_str())),
        (None, Some(step)) => format!("At step {}", step.path),
        (None, None) => "Starting".into(),
    }
}

/// For each step in the file now, which one it was when the run began. Changed and new ones
/// have no time.
pub fn kept(now: &[String], then: &[String]) -> Vec<Option<usize>> {
    let same = |(a, b): &(&String, &String)| a == b;
    let head = now.iter().zip(then).take_while(same).count();
    let room = now.len().min(then.len()) - head;
    let tail = now.iter().rev().zip(then.iter().rev()).take(room).take_while(same).count();
    (0..now.len())
        .map(|i| match i {
            _ if i < head => Some(i),
            _ if i >= now.len() - tail => Some(i + then.len() - now.len()),
            _ => None,
        })
        .collect()
}

/// How several screens stand in a place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stand {
    pub per_row: usize,
    /// The width of every tile, and the height of every picture.
    pub tile: f32,
    pub picture: f32,
}

/// The arrangement with the largest pictures. `shapes`: width by height of each screen;
/// `words`: the height of what is under a picture; `gap`: between two tiles; `least`: what a
/// tile needs for its words.
pub fn stand(room: (f32, f32), shapes: &[f32], words: f32, gap: f32, least: f32) -> Stand {
    let widest = shapes.iter().copied().fold(0.2_f32, f32::max);
    let of = |per_row: usize| {
        let rows = shapes.len().div_ceil(per_row).max(1) as f32;
        let across = (room.0 - (per_row - 1) as f32 * gap) / per_row as f32;
        let upright = (room.1 - (rows - 1.) * gap) / rows - words;
        let picture = upright.min(across / widest).max(60.);
        Stand { per_row, tile: (picture * widest).max(least), picture }
    };
    let mut best = of(1);
    for per_row in 2..=shapes.len() {
        let next = of(per_row);
        let fits = per_row as f32 * (next.tile + gap) - gap <= room.0 + 0.01;
        if fits && next.picture > best.picture {
            best = next;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runview::StepView;

    fn job(n: u64, device: &str, steps: &[(&str, Option<StepStatus>, u64)], status: Option<FlowStatus>) -> JobView {
        JobView {
            job: n,
            device: DeviceId::new(device),
            flow: "Login".into(),
            row: None,
            attempt: 1,
            status,
            steps: steps
                .iter()
                .map(|(path, status, ms)| StepView {
                    path: (*path).into(),
                    label: "tap".into(),
                    status: *status,
                    duration_ms: *ms,
                    message: None,
                })
                .collect(),
            duration_ms: 0,
            message: None,
            screenshots: vec![],
        }
    }

    fn run(jobs: Vec<JobView>) -> RunView {
        RunView { total_jobs: jobs.len(), jobs, ..RunView::default() }
    }

    fn names(id: &DeviceId) -> String {
        match id.as_str() {
            "a" => "Pixel 10 emulator".into(),
            "b" => "Pixel 9 emulator".into(),
            other => other.into(),
        }
    }

    const OK: Option<StepStatus> = Some(StepStatus::Passed);
    const BAD: Option<StepStatus> = Some(StepStatus::Failed);

    #[test]
    fn one_device_has_no_columns() {
        assert!(Beside::read(&run(vec![]), names).is_none());
        let twice = vec![job(1, "a", &[], Some(FlowStatus::Failed)), job(2, "a", &[], None)];
        assert!(Beside::read(&run(twice), names).is_none());
    }

    #[test]
    fn columns_stand_by_name_and_say_the_short_one() {
        let b = Beside::read(&run(vec![job(1, "a", &[], None), job(2, "b", &[], None)]), names).unwrap();
        let shown: Vec<_> = b.devices.iter().map(|d| (d.device.as_str(), d.name.as_str(), d.short.as_str())).collect();
        assert_eq!(shown, [("b", "Pixel 9 emulator", "Pixel 9"), ("a", "Pixel 10 emulator", "Pixel 10")]);
    }

    #[test]
    fn a_short_name_two_devices_share_stays_whole() {
        let same = |id: &DeviceId| if id.as_str() == "a" { "iPad simulator".into() } else { "iPad".to_string() };
        let b = Beside::read(&run(vec![job(1, "a", &[], None), job(2, "b", &[], None)]), same).unwrap();
        assert_eq!(b.devices.iter().map(|d| d.short.as_str()).collect::<Vec<_>>(), ["iPad", "iPad simulator"]);
    }

    #[test]
    fn a_step_says_what_it_did_on_each_device() {
        let a = job(1, "a", &[("1", OK, 400), ("2", BAD, 900)], Some(FlowStatus::Failed));
        let b = job(2, "b", &[("1", OK, 300), ("2", None, 0)], None);
        let b = Beside::read(&run(vec![a, b]), names).unwrap();
        assert!(matches!(b.at(0, 0), Beat::Done(t) if t.ms == 300));
        assert!(matches!(b.at(0, 1), Beat::Done(t) if t.ms == 400));
        assert_eq!(*b.at(1, 0), Beat::Running);
        assert!(matches!(b.at(1, 1), Beat::Done(t) if t.failed()));
        assert_eq!(*b.at(2, 0), Beat::Waiting, "still on its way there");
        assert_eq!(*b.at(2, 1), Beat::NotRun, "it ended before");
        assert!(!b.failed(0));
        assert!(b.failed(1));
    }

    #[test]
    fn a_step_cut_off_with_its_run_is_not_running() {
        let stopped = Some(FlowStatus::Cancelled);
        let jobs = vec![job(1, "a", &[("1", None, 0)], stopped), job(2, "b", &[("1", OK, 5)], stopped)];
        let b = Beside::read(&run(jobs), names).unwrap();
        assert_eq!(*b.at(0, 1), Beat::NotRun);
    }

    #[test]
    fn only_the_steps_of_the_file_itself_count() {
        let sub = [("1", OK, 900), ("1.1", OK, 400), ("teardown.1", OK, 7)];
        let jobs = vec![job(1, "a", &sub, None), job(2, "b", &sub, None)];
        let b = Beside::read(&run(jobs), names).unwrap();
        assert!(matches!(b.at(0, 0), Beat::Done(t) if t.ms == 900));
        assert_eq!(*b.at(1, 0), Beat::Waiting);
    }

    #[test]
    fn the_last_attempt_counts() {
        let jobs = vec![
            job(1, "a", &[("1", BAD, 900)], Some(FlowStatus::Failed)),
            job(2, "b", &[("1", OK, 300)], Some(FlowStatus::Passed)),
            job(3, "a", &[("1", OK, 200)], Some(FlowStatus::Passed)),
        ];
        let b = Beside::read(&run(jobs), names).unwrap();
        assert!(matches!(b.at(0, 1), Beat::Done(t) if t.ms == 200));
        assert!(!b.failed(0));
    }

    fn of_row(mut j: JobView, row: &str) -> JobView {
        j.row = Some(row.into());
        j
    }

    #[test]
    fn all_columns_show_the_same_data_row() {
        let done = Some(FlowStatus::Passed);
        let mut jobs = vec![
            of_row(job(1, "a", &[("1", OK, 1)], done), "ann"),
            of_row(job(2, "b", &[("1", OK, 2)], done), "ann"),
            of_row(job(3, "a", &[("1", OK, 3)], done), "bob"),
        ];
        // Only one device got to the second row: the first is the one to compare.
        let b = Beside::read(&run(jobs.clone()), names).unwrap();
        assert_eq!(b.row.as_deref(), Some("ann"));
        jobs.push(of_row(job(4, "b", &[("1", OK, 4)], done), "bob"));
        let b = Beside::read(&run(jobs.clone()), names).unwrap();
        assert_eq!(b.row.as_deref(), Some("bob"));
        assert!(matches!(b.at(0, 0), Beat::Done(t) if t.ms == 4));
        // A row that failed is what one wants to see.
        jobs[1].status = Some(FlowStatus::Failed);
        assert_eq!(Beside::read(&run(jobs), names).unwrap().row.as_deref(), Some("ann"));
    }

    #[test]
    fn rows_shared_out_have_no_columns() {
        let jobs = vec![of_row(job(1, "a", &[], None), "ann"), of_row(job(2, "b", &[], None), "bob")];
        assert!(Beside::read(&run(jobs), names).is_none());
    }

    #[test]
    fn times_stay_with_their_steps_when_the_file_changes() {
        let t = |s: &[&str]| s.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        let then = t(&["launch", "tap: A", "tap: B"]);
        assert_eq!(kept(&then, &then), [Some(0), Some(1), Some(2)]);
        assert_eq!(kept(&t(&["launch", "back", "tap: A", "tap: B"]), &then), [Some(0), None, Some(1), Some(2)]);
        assert_eq!(kept(&t(&["launch", "tap: B"]), &then), [Some(0), Some(2)]);
        assert_eq!(kept(&t(&["launch", "tap: X", "tap: B"]), &then), [Some(0), None, Some(2)]);
        // The same step twice: no time is shown on two lines.
        assert_eq!(kept(&t(&["back", "back"]), &t(&["back"])), [Some(0), None]);
        assert_eq!(kept(&t(&["back"]), &t(&["back", "back"])), [Some(0)]);
        assert_eq!(kept(&[], &then), []);
    }

    #[test]
    fn a_device_says_where_it_is_or_how_it_ended() {
        use FlowStatus as F;
        let (ok, bad) = (Some(StepStatus::Passed), Some(StepStatus::Failed));
        let says = |steps: &[_], end| state(&job(1, "a", steps, end));
        assert_eq!(says(&[], None), "Starting");
        assert_eq!(says(&[("1", ok, 1), ("2", None, 0)], None), "At step 2");
        // The one it did last, while the next has not begun.
        assert_eq!(says(&[("1", ok, 1)], None), "At step 1");
        assert_eq!(says(&[("1", ok, 1)], Some(F::Passed)), "Passed");
        assert_eq!(says(&[("1", ok, 1), ("2", bad, 1)], Some(F::Failed)), "Failed at step 2");
        assert_eq!(says(&[("1", ok, 1)], Some(F::Flaky)), "Passed on a retry");
        assert_eq!(says(&[("1", ok, 1), ("2", bad, 1)], Some(F::Cancelled)), "Cancelled");
    }

    fn of(room: (f32, f32), shapes: &[f32]) -> Stand {
        stand(room, shapes, 40., 10., 90.)
    }

    #[test]
    fn two_phones_take_the_height_there_is() {
        assert_eq!(of((500., 440.), &[0.5, 0.5]), Stand { per_row: 2, tile: 200., picture: 400. });
    }

    #[test]
    fn in_a_narrow_place_they_take_its_width() {
        assert_eq!(of((210., 440.), &[0.5, 0.5]), Stand { per_row: 2, tile: 100., picture: 200. });
    }

    #[test]
    fn many_phones_take_more_rows() {
        let s = of((320., 900.), &[0.5; 6]);
        assert_eq!(s.per_row, 2, "three in a row would be smaller");
        assert!(s.picture > 250. && 3. * (s.picture + 40.) + 20. <= 900.);
    }

    #[test]
    fn a_tile_has_room_for_its_words_and_a_flat_place_still_shows_something() {
        let s = of((210., 130.), &[0.5, 0.5]);
        assert_eq!((s.per_row, s.tile, s.picture), (2, 90., 90.));
        let none = of((210., 20.), &[0.5]);
        assert!(none.picture >= 60., "it scrolls then");
        assert_eq!(of((210., 400.), &[]).per_row, 1);
    }

    #[test]
    fn a_wide_screen_stays_in_its_tile() {
        let s = of((410., 900.), &[0.5, 2.]);
        assert!(s.picture * 2. <= s.tile + 0.01);
        assert!(s.per_row as f32 * (s.tile + 10.) - 10. <= 410.);
    }
}
