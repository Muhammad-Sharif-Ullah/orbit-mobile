//! Using the device by hand: what the person does goes straight to it, and nothing is recorded.

use std::sync::Arc;
use std::time::Duration;

use orbit_core::{Point, Size};
use orbit_driver::{Driver, Key};

use crate::record::Gesture;

/// One thing done by hand.
#[derive(Debug, Clone, PartialEq)]
pub enum Direct {
    Gesture(Gesture),
    Key(Key),
    Type(String),
    Erase(u32),
    HideKeyboard,
    /// Turn the screen: from upright to its side, and back.
    Rotate,
    OpenLink(String),
    /// A pretend position, or `None` for the real one.
    Location(Option<(f64, f64)>),
    /// Dark (true) or light.
    Appearance(bool),
    /// Leave `app` for a while, then bring it back as it was.
    Background {
        app: String,
        away: Duration,
    },
    Install(std::path::PathBuf),
    Uninstall(String),
}

impl Direct {
    /// What a key pressed on the computer's keyboard does on the device: `name` is the key's
    /// name, `text` what it types.
    pub fn from_key(name: &str, text: Option<&str>) -> Option<Self> {
        if name == "backspace" {
            return Some(Self::Erase(1));
        }
        match text.filter(|t| !t.is_empty() && !t.chars().any(char::is_control)) {
            Some(t) => Some(Self::Type(t.to_string())),
            None => Key::parse(name).map(Self::Key),
        }
    }

    /// For an error message. Not the text typed: it may be a password.
    fn name(&self) -> String {
        match self {
            Self::Gesture(Gesture::Tap(_)) => "the tap".into(),
            Self::Gesture(Gesture::LongPress(..)) => "the long press".into(),
            Self::Gesture(Gesture::Swipe { .. }) => "the swipe".into(),
            Self::Key(k) => format!("the key `{}`", k.name()),
            Self::Type(_) => "typing".into(),
            Self::Erase(_) => "erasing".into(),
            Self::HideKeyboard => "hiding the keyboard".into(),
            Self::Rotate => "turning the screen".into(),
            Self::OpenLink(url) => format!("opening {url}"),
            Self::Location(Some(_)) => "setting the location".into(),
            Self::Location(None) => "giving back the real location".into(),
            Self::Appearance(dark) => format!("switching to {} mode", if *dark { "dark" } else { "light" }),
            Self::Background { .. } => "sending the app away and back".into(),
            Self::Install(f) => format!("installing {}", f.display()),
            Self::Uninstall(app) => format!("removing {app}"),
        }
    }
}

/// Where a click on the picture is on the device, when only the picture is new and the screen's
/// size is known from before: `x` and `y` go from 0 to 1. None when the device was turned since.
pub fn on_screen(x: f32, y: f32, picture: Size, screen: Size) -> Option<Point> {
    let upright = |s: Size| s.height >= s.width;
    if !(0. ..=1.).contains(&x) || !(0. ..=1.).contains(&y) || upright(picture) != upright(screen) {
        return None;
    }
    let at = |part: f32, whole: i32| ((part * whole as f32).round() as i32).clamp(0, (whole - 1).max(0));
    Some(Point::new(at(x, screen.width), at(y, screen.height)))
}

/// Do it on the device. The error says what went wrong, never what was typed.
pub async fn perform(driver: Arc<dyn Driver>, what: Direct, limit: Duration) -> Result<(), String> {
    let name = what.name();
    let done = tokio::time::timeout(limit, async move {
        match what {
            Direct::Gesture(Gesture::Tap(p)) => driver.tap(p).await,
            Direct::Gesture(Gesture::LongPress(p, hold)) => driver.long_press(p, hold).await,
            Direct::Gesture(Gesture::Swipe { from, to, duration }) => driver.swipe(from, to, duration).await,
            Direct::Key(k) => driver.key(k).await,
            Direct::Type(t) => driver.type_text(&t).await,
            Direct::Erase(n) => driver.erase(n).await,
            Direct::HideKeyboard => driver.hide_keyboard().await,
            Direct::Rotate => driver.rotate().await,
            Direct::OpenLink(url) => driver.open_link(&url).await,
            Direct::Location(at) => driver.set_location(at).await,
            Direct::Appearance(dark) => driver.set_appearance(dark).await,
            Direct::Background { app, away } => {
                driver.key(Key::Home).await?;
                tokio::time::sleep(away).await;
                let opts = orbit_driver::LaunchOptions { stop_first: false, ..Default::default() };
                driver.launch_app(&app, &opts).await
            }
            Direct::Install(file) => driver.install_app(&file).await,
            Direct::Uninstall(app) => driver.uninstall_app(&app).await,
        }
    });
    match done.await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(format!("{name} did not work on the device: {e}")),
        Err(_) => Err(format!("{name} took longer than {}s; check the device, then press Refresh", limit.as_secs())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orbit_mock::{Action, MockDevice, build};

    const LIMIT: Duration = Duration::from_secs(5);

    async fn device() -> MockDevice {
        let app = build::login_app();
        let package = app.package.clone();
        let dev = MockDevice::new("m").with_app(app);
        dev.launch_app(&package, &orbit_driver::LaunchOptions::default()).await.unwrap();
        dev
    }

    #[tokio::test(start_paused = true)]
    async fn each_action_reaches_the_device_as_it_was_made() {
        let dev = Arc::new(device().await);
        let before = dev.actions().len();
        let (a, b) = (Point::new(100, 900), Point::new(100, 300));
        let swipe = Gesture::Swipe { from: a, to: b, duration: Duration::from_millis(250) };
        for what in [Direct::Gesture(Gesture::Tap(a)), Direct::Gesture(swipe), Direct::Key(Key::Home), Direct::Rotate] {
            perform(dev.clone(), what, LIMIT).await.unwrap();
        }
        let done = dev.actions().split_off(before);
        assert!(
            matches!(done.as_slice(), [Action::Tap(p), Action::Swipe(f, t), Action::Key(Key::Home), Action::Rotate]
            if *p == a && *f == a && *t == b),
            "{done:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn device_controls_by_hand() {
        let dev = Arc::new(device().await);
        let before = dev.actions().len();
        let app = build::login_app().package;
        for what in [
            Direct::OpenLink("myapp://x".into()),
            Direct::Location(Some((1.0, 2.0))),
            Direct::Appearance(true),
            Direct::Background { app, away: Duration::from_secs(1) },
        ] {
            perform(dev.clone(), what, LIMIT).await.unwrap();
        }
        let done = dev.actions().split_off(before);
        assert!(
            matches!(
                done.as_slice(),
                [
                    Action::OpenLink(_),
                    Action::Location(Some(_)),
                    Action::Appearance(true),
                    Action::Key(Key::Home),
                    Action::Launch(_)
                ]
            ),
            "{done:?}"
        );
    }

    /// A hand is never quite still: the same limit as for recording.
    #[tokio::test(start_paused = true)]
    async fn a_shaky_click_is_a_tap() {
        let dev = Arc::new(device().await);
        let from = Point::new(500, 500);
        let shaky = Gesture::Swipe { from, to: Point::new(503, 498), duration: Duration::from_millis(100) };
        let wide = Size::new(1080, 2400);
        assert_eq!(shaky.steadied(wide), Gesture::Tap(from));
        perform(dev.clone(), Direct::Gesture(shaky.steadied(wide)), LIMIT).await.unwrap();
        assert!(matches!(dev.actions().last(), Some(Action::Tap(_))));
        let real = Gesture::Swipe { from, to: Point::new(500, 900), duration: Duration::from_millis(100) };
        assert_eq!(real.steadied(wide), real);
        // Holding without moving much is a long press.
        let held = Gesture::Swipe { from, to: Point::new(503, 498), duration: Duration::from_secs(1) };
        assert_eq!(held.steadied(wide), Gesture::LongPress(from, Duration::from_secs(1)));
    }

    #[test]
    fn keys_type_or_press() {
        assert_eq!(Direct::from_key("a", Some("a")), Some(Direct::Type("a".into())));
        assert_eq!(Direct::from_key("space", Some(" ")), Some(Direct::Type(" ".into())));
        assert_eq!(Direct::from_key("backspace", None), Some(Direct::Erase(1)));
        assert_eq!(Direct::from_key("enter", Some("\n")), Some(Direct::Key(Key::Enter)));
        assert_eq!(Direct::from_key("f5", None), None);
    }

    #[test]
    fn a_click_is_placed_by_the_size_known_from_before() {
        // An iPad: the picture has twice the pixels the taps are counted in.
        let (picture, screen) = (Size::new(1488, 2266), Size::new(744, 1133));
        assert_eq!(on_screen(0.5, 0.5, picture, screen), Some(Point::new(372, 567)));
        assert_eq!(on_screen(1.2, 0.5, picture, screen), None);
        // Turned since: the known size is of the other way up.
        assert_eq!(on_screen(0.5, 0.5, Size::new(2266, 1488), screen), None);
    }

    #[tokio::test(start_paused = true)]
    async fn an_error_does_not_repeat_what_was_typed() {
        let dev = device().await;
        dev.unplug_handle().store(true, std::sync::atomic::Ordering::SeqCst);
        let e = perform(Arc::new(dev), Direct::Type("hunter2".into()), LIMIT).await.unwrap_err();
        assert!(!e.contains("hunter2") && e.contains("typing"), "{e}");
    }
}
