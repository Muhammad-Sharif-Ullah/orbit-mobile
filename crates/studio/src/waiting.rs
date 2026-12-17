//! What the user did on the phone and Orbit has not handled yet, in order.
//!
//! People click and type faster than a device answers. Each input waits for the ones before it:
//! a letter must not arrive before the click on its field, and no click may be lost.

use std::collections::VecDeque;

use crate::direct::Direct;
use crate::record::Gesture;

#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// A click, long press or swipe on the picture.
    Gesture(Gesture),
    /// A key typed on the phone: its name, and the character it produces.
    Key(String, Option<String>),
    /// A step from a button (`home`, `back`, an assert).
    Step(String),
    /// Done by hand, without recording it.
    Direct(Direct),
}

/// What is going on with the device now.
#[derive(Debug, Clone, Copy, Default)]
pub struct Activity {
    /// A step is running.
    pub step: bool,
    /// The screen is being read.
    pub reading: bool,
    /// Typed text is on its way to the device.
    pub typing: bool,
    /// The picture changed since the screen was last read.
    pub stale: bool,
}

#[derive(Debug, PartialEq)]
pub enum Next {
    /// Nothing to do now: ask again when something finished.
    Wait,
    /// Read the screen, then ask again.
    ReadScreen,
    Do(Input),
}

#[derive(Debug, Default)]
pub struct Waiting {
    queue: VecDeque<Input>,
    /// Screen reads made for the gesture in front.
    reads: u8,
}

impl Waiting {
    /// Reads before a gesture is used anyway, on a screen that never stops moving.
    const MAX_READS: u8 = 2;

    pub fn push(&mut self, input: Input) {
        self.queue.push_back(input);
    }

    pub fn len(&self) -> usize {
        self.queue.len()
    }

    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Forget everything: it was meant for another screen, device or flow.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The next thing to do. Call it whenever an input was added or something finished.
    pub fn next(&mut self, now: Activity) -> Next {
        let ready = match self.queue.front() {
            None => false,
            // Letters join the text being typed. Enter is a step: the text must be there first.
            Some(Input::Key(name, _)) => !now.step && (name != "enter" || !now.typing),
            Some(Input::Step(_)) => !now.step && !now.typing,
            Some(Input::Direct(Direct::Type(_) | Direct::Erase(_))) => !now.step,
            Some(Input::Direct(_)) => !now.step && !now.typing,
            Some(Input::Gesture(_)) => !now.step && !now.typing && !now.reading,
        };
        if !ready {
            return Next::Wait;
        }
        if now.stale && self.reads < Self::MAX_READS && matches!(self.queue.front(), Some(Input::Gesture(_))) {
            self.reads += 1;
            return Next::ReadScreen;
        }
        self.reads = 0;
        self.queue.pop_front().map_or(Next::Wait, Next::Do)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_core::Point;

    const IDLE: Activity = Activity { step: false, reading: false, typing: false, stale: false };

    fn tap(x: i32) -> Input {
        Input::Gesture(Gesture::Tap(Point::new(x, 1)))
    }

    fn key(k: &str) -> Input {
        Input::Key(k.into(), Some(k.into()))
    }

    fn waiting(inputs: &[Input]) -> Waiting {
        let mut w = Waiting::default();
        inputs.iter().cloned().for_each(|i| w.push(i));
        w
    }

    #[test]
    fn everything_is_handled_once_and_in_order() {
        let all = [tap(1), key("a"), tap(2), Input::Step("home".into())];
        let mut w = waiting(&all);
        for i in all {
            assert_eq!(w.next(Activity { step: true, ..IDLE }), Next::Wait, "the step before is still running");
            assert_eq!(w.next(IDLE), Next::Do(i));
        }
        assert_eq!(w.next(IDLE), Next::Wait);
    }

    #[test]
    fn a_click_waits_for_the_typing_before_it() {
        let mut w = waiting(&[tap(1)]);
        assert_eq!(w.next(Activity { typing: true, ..IDLE }), Next::Wait);
        assert_eq!(w.next(Activity { reading: true, ..IDLE }), Next::Wait);
        assert_eq!(w.next(IDLE), Next::Do(tap(1)));
    }

    /// Typing changes the picture, which starts a read: letters must not wait for that.
    #[test]
    fn typing_goes_on_during_reads_and_earlier_typing() {
        let mut w = waiting(&[key("a"), key("enter")]);
        let busy = Activity { reading: true, typing: true, stale: true, step: false };
        assert_eq!(w.next(busy), Next::Do(key("a")));
        assert_eq!(w.next(busy), Next::Wait, "enter is a step: the text must be there first");
        assert_eq!(w.next(Activity { typing: false, ..busy }), Next::Do(key("enter")));
    }

    /// By hand, the place clicked is all that counts: no read of the screen holds it up.
    #[test]
    fn by_hand_waits_only_for_what_was_done_before() {
        let press = Input::Direct(Direct::Gesture(Gesture::Tap(Point::new(1, 1))));
        let letter = Input::Direct(Direct::Type("a".into()));
        let reading = Activity { reading: true, stale: true, ..IDLE };
        let mut w = waiting(&[press.clone(), letter.clone(), letter.clone(), press.clone()]);
        assert_eq!(w.next(Activity { step: true, ..IDLE }), Next::Wait);
        assert_eq!(w.next(reading), Next::Do(press.clone()));
        assert_eq!(w.next(reading), Next::Do(letter.clone()));
        let typing = Activity { typing: true, ..reading };
        assert_eq!(w.next(typing), Next::Do(letter), "letters join the text on its way");
        assert_eq!(w.next(typing), Next::Wait);
        assert_eq!(w.next(reading), Next::Do(press));
    }

    #[test]
    fn a_click_is_matched_with_the_screen_it_was_made_on() {
        let stale = Activity { stale: true, ..IDLE };
        let mut w = waiting(&[tap(1), tap(2)]);
        assert_eq!(w.next(stale), Next::ReadScreen);
        assert_eq!(w.next(IDLE), Next::Do(tap(1)));
        // A screen that never stops moving must not block the recording.
        assert_eq!(w.next(stale), Next::ReadScreen);
        assert_eq!(w.next(stale), Next::ReadScreen);
        assert_eq!(w.next(stale), Next::Do(tap(2)));
    }
}
