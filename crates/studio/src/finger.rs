//! A finger that follows the person live: clicks and drags go to the device while they happen,
//! and scrolling drags the page along instead of sending one swipe at the end.
//!
//! Positions are parts of the screen, from 0 to 1.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use orbit_driver::{Driver, FingerPhase as Phase};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

pub type Event = (Phase, f32, f32);

/// Sends events to one device, in order. Moves that pile up are skipped: only the newest counts.
#[derive(Debug)]
pub struct Finger {
    tx: UnboundedSender<Event>,
    problem: Arc<Mutex<Option<String>>>,
}

/// One event takes milliseconds; a device that needs longer is stuck.
const LIMIT: Duration = Duration::from_secs(3);

impl Finger {
    /// Dropping the finger lifts it.
    pub fn start(rt: &tokio::runtime::Handle, driver: Arc<dyn Driver>) -> Self {
        let (tx, rx) = unbounded_channel();
        let problem = Arc::new(Mutex::new(None));
        rt.spawn(follow(driver, rx, Arc::clone(&problem)));
        Self { tx, problem }
    }

    pub fn send(&self, events: impl IntoIterator<Item = Event>) {
        for e in events {
            // Closed only when the app ends.
            let _ = self.tx.send(e);
        }
    }

    /// Why the last touch did not arrive, once.
    pub fn problem(&self) -> Option<String> {
        self.problem.lock().ok()?.take()
    }
}

async fn follow(driver: Arc<dyn Driver>, mut rx: UnboundedReceiver<Event>, problem: Arc<Mutex<Option<String>>>) {
    let mut held = None;
    let mut next = None;
    loop {
        let event = match next.take() {
            Some(e) => Some(e),
            None => rx.recv().await,
        };
        let Some(mut event) = event else { break };
        while event.0 == Phase::Move {
            match rx.try_recv() {
                Ok(e) if e.0 == Phase::Move => event = e,
                Ok(e) => {
                    next = Some(e);
                    break;
                }
                Err(_) => break,
            }
        }
        let (phase, x, y) = event;
        // After a failure the rest of that touch is dropped.
        if phase != Phase::Down && held.is_none() {
            continue;
        }
        let sent = tokio::time::timeout(LIMIT, driver.finger(phase, x, y)).await;
        held = (phase != Phase::Up).then_some((x, y));
        let failed = match sent {
            Ok(Ok(())) => continue,
            Ok(Err(e)) => e.to_string(),
            Err(_) => "the device did not take the touch in time; press Refresh".to_string(),
        };
        held = None;
        if let Ok(mut p) = problem.lock() {
            *p = Some(failed);
        }
    }
    if let Some((x, y)) = held {
        let _ = tokio::time::timeout(LIMIT, driver.finger(Phase::Up, x, y)).await;
    }
}

/// Less than this is not a scroll yet: the finger would be taken for a tap.
const SLOP_X: f32 = 0.03;
const SLOP_Y: f32 = 0.016;
/// The finger starts and stays this far from the edges, which mean other things.
const LOW: f32 = 0.1;
const HIGH: f32 = 0.9;

/// Turns the steps of a wheel or trackpad into a finger dragging the page.
#[derive(Debug, Default)]
pub struct Scroller {
    /// Where the finger is, once it is down.
    at: Option<(f32, f32)>,
    /// Scrolled since, while it is still up.
    waiting: (f32, f32),
    /// It was lifted for want of room: start again with as much room as there is.
    again: bool,
}

impl Scroller {
    /// The page moves by (`dx`, `dy`); the mouse is over `over`.
    pub fn wheel(&mut self, over: (f32, f32), dx: f32, dy: f32) -> Vec<Event> {
        let mut out = Vec::new();
        if let Some((x, y)) = self.at {
            let (nx, ny) = (x + dx, y + dy);
            let inside = |v: f32| (LOW..=HIGH).contains(&v);
            if inside(nx) && inside(ny) {
                self.at = Some((nx, ny));
                return vec![(Phase::Move, nx, ny)];
            }
            // No room left: lift it and go on from the other side.
            out.push((Phase::Up, x, y));
            self.at = None;
            self.again = true;
        }
        let (wx, wy) = (self.waiting.0 + dx, self.waiting.1 + dy);
        self.waiting = (wx, wy);
        if wx.abs() < SLOP_X && wy.abs() < SLOP_Y {
            return out;
        }
        let span = HIGH - LOW;
        let (wx, wy) = (wx.clamp(-span, span), wy.clamp(-span, span));
        // Give a long scroll the whole screen when the mouse is near the edge it goes to.
        let start = |v: f32, d: f32, main: bool| {
            let v = v.clamp(LOW, HIGH);
            match v + d {
                end if (LOW..=HIGH).contains(&end) && (!main || !(self.again || out_of_room(v, d))) => v,
                _ if d < 0. => HIGH,
                _ => LOW,
            }
        };
        let vertical = wy.abs() >= wx.abs();
        let (x, y) = (start(over.0, wx, !vertical), start(over.1, wy, vertical));
        let end = (x + wx, y + wy);
        out.push((Phase::Down, x, y));
        out.push((Phase::Move, end.0, end.1));
        self.at = Some(end);
        self.again = false;
        self.waiting = (0., 0.);
        out
    }

    /// The wheel stopped.
    pub fn end(&mut self) -> Vec<Event> {
        self.waiting = (0., 0.);
        self.again = false;
        self.at.take().map(|(x, y)| (Phase::Up, x, y)).into_iter().collect()
    }
}

/// Less than a fifth of the screen left in the direction of `d`.
fn out_of_room(v: f32, d: f32) -> bool {
    if d < 0. { v - LOW < 0.2 } else { HIGH - v < 0.2 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_mock::{Action, MockDevice};

    const MIDDLE: (f32, f32) = (0.5, 0.5);

    #[test]
    fn a_scroll_drags_the_page_as_far_as_the_wheel_went() {
        let mut s = Scroller::default();
        let mut all = Vec::new();
        for _ in 0..20 {
            all.extend(s.wheel(MIDDLE, 0., -0.01));
        }
        all.extend(s.end());
        assert_eq!(all[0], (Phase::Down, 0.5, 0.5));
        let last = all[all.len() - 1];
        assert_eq!(last.0, Phase::Up);
        assert!((last.2 - 0.3).abs() < 1e-4, "{last:?}");
        assert_eq!(all.iter().filter(|e| e.0 == Phase::Down).count(), 1);
    }

    #[test]
    fn a_touch_of_the_wheel_is_never_a_tap() {
        let mut s = Scroller::default();
        assert_eq!(s.wheel(MIDDLE, 0., -0.01), []);
        assert_eq!(s.end(), []);
        // What was left over does not count later.
        assert_eq!(s.wheel(MIDDLE, 0., -0.01), []);
    }

    #[test]
    fn a_long_scroll_goes_on_from_the_other_side() {
        let mut s = Scroller::default();
        let (mut moved, mut downs, mut at) = (0., 0, 0.);
        for _ in 0..100 {
            for (phase, _, y) in s.wheel(MIDDLE, 0., -0.03) {
                assert!((LOW - 1e-4..=HIGH + 1e-4).contains(&y), "{y}");
                match phase {
                    Phase::Down => downs += 1,
                    Phase::Move => moved += at - y,
                    Phase::Up => {}
                }
                at = y;
            }
        }
        assert!((moved - 3.).abs() < 1e-3, "moved {moved}");
        assert!((4..=6).contains(&downs), "{downs}");
    }

    #[tokio::test]
    async fn events_arrive_in_order_and_a_dropped_finger_is_lifted() {
        let dev = Arc::new(MockDevice::new("m"));
        let f = Finger::start(&tokio::runtime::Handle::current(), dev.clone());
        f.send([(Phase::Down, 0.5, 0.5), (Phase::Move, 0.5, 0.4), (Phase::Move, 0.5, 0.3)]);
        drop(f);
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(5)).await;
            if dev.actions().len() == 3 {
                break;
            }
        }
        let up = |p, y| Action::Finger(p, 0.5, y);
        // The older of the two moves was skipped.
        assert_eq!(dev.actions(), [up(Phase::Down, 0.5), up(Phase::Move, 0.3), up(Phase::Up, 0.3)]);
    }
}
