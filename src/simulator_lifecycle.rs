//! The app's lifecycle: active, inactive, and background, as the Home button,
//! the home screen, and locking the device move it between them.
//!
//! iOS calls the application delegate and posts the matching notifications
//! in a fixed order. Going home or locking the device resigns active
//! (`applicationWillResignActive:`, `UIApplicationWillResignActiveNotification`)
//! and enters the background (`applicationDidEnterBackground:`,
//! `UIApplicationDidEnterBackgroundNotification`). Returning enters the
//! foreground (`applicationWillEnterForeground:`,
//! `UIApplicationWillEnterForegroundNotification`) and becomes active
//! (`applicationDidBecomeActive:`, `UIApplicationDidBecomeActiveNotification`).
//! An app with a scene manifest also hears the `UIScene` notifications, before
//! the application ones. `applicationState` is active during
//! `applicationWillResignActive:` and `applicationDidBecomeActive:`, and
//! background during `applicationDidEnterBackground:` and
//! `applicationWillEnterForeground:`; it is inactive while the app launches.
//!
//! Ycode keeps a backgrounded app running: timers and dispatch queues keep
//! firing, and only display links stop. iOS suspends a backgrounded app after
//! a few seconds, which Ycode doesn't simulate.
//!
//! The preview's Device menu and `YCODE_LIFECYCLE_AFTER_FIRST_FRAME` (or
//! `simulate --lifecycle`) drive it: `[<seconds>s:]<event>` steps separated by
//! `;`, each that many seconds after the first frame, where the events are
//! `home`, `open`, `lock`, `unlock`, and `terminate`.

use std::collections::VecDeque;
use std::path::PathBuf;

use crate::simulator_darwin::NotificationObserver;

/// `UIApplicationState` and, with the same values,
/// `UISceneActivationState`'s foreground and background states.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AppState {
    Active = 0,
    #[default]
    Inactive = 1,
    Background = 2,
}

impl AppState {
    pub fn raw(self) -> u64 {
        self as u64
    }
}

/// What the user does to the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleEvent {
    /// Press Home: go to the home screen, or wake a locked device.
    Home,
    /// Tap the app's icon on the home screen.
    Open,
    /// Press the side button to lock the device.
    Lock,
    /// Unlock the device, returning to what it showed before.
    Unlock,
    /// Quit the app, as swiping it away in the app switcher does.
    Terminate,
}

impl LifecycleEvent {
    pub fn parse(text: &str) -> Result<Self, String> {
        Ok(match text.trim() {
            "home" => Self::Home,
            "open" | "launch" => Self::Open,
            "lock" => Self::Lock,
            "unlock" => Self::Unlock,
            "terminate" | "quit" => Self::Terminate,
            other => {
                return Err(format!(
                    "{other}: expected home, open, lock, unlock, or terminate."
                ));
            }
        })
    }
}

/// Scripted events: `[<seconds>s:]<event>` steps separated by `;`, each that
/// many seconds after the first frame (immediately without a delay).
pub fn parse_script(spec: &str) -> Result<Vec<(f64, LifecycleEvent)>, String> {
    spec.split(';')
        .filter(|step| !step.trim().is_empty())
        .map(|step| {
            let step = step.trim();
            let (delay, event) = match step.split_once("s:") {
                Some((delay, rest)) if delay.trim().parse::<f64>().is_ok() => {
                    (delay.trim().parse::<f64>().unwrap_or_default(), rest)
                }
                _ => (0.0, step),
            };
            if !(delay >= 0.0 && delay.is_finite()) {
                return Err(format!("{step}: the delay must not be negative."));
            }
            Ok((delay, LifecycleEvent::parse(event)?))
        })
        .collect()
}

/// Lifecycle input for one app run.
#[derive(Debug, Default)]
pub struct LifecycleIo {
    /// Scripted events and their delays after the first frame, in seconds.
    pub script: Vec<(f64, LifecycleEvent)>,
    /// Events from the preview window.
    pub commands: VecDeque<LifecycleEvent>,
    /// Where a headless run saves the home screen each time it shows.
    pub home_screenshot: Option<PathBuf>,
}

/// What the device shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Screen {
    #[default]
    App,
    Home,
    /// The screen is off; `home` is what unlocking returns to.
    Locked { home: bool },
    /// The app was quit.
    Terminated,
}

impl Screen {
    /// The screen after `event`, or `None` when the event does nothing here.
    pub fn after(self, event: LifecycleEvent) -> Option<Self> {
        use LifecycleEvent as E;
        Some(match (self, event) {
            (Self::Terminated, _) => return None,
            (_, E::Terminate) => Self::Terminated,
            (Self::App, E::Home) => Self::Home,
            (Self::Home, E::Open) => Self::App,
            (Self::App, E::Lock) => Self::Locked { home: false },
            (Self::Home, E::Lock) => Self::Locked { home: true },
            (Self::Locked { home }, E::Unlock | E::Home) => {
                if home {
                    Self::Home
                } else {
                    Self::App
                }
            }
            _ => return None,
        })
    }
}

/// The object a lifecycle notification is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    Application,
    Scene,
}

/// The argument a lifecycle message takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Argument {
    /// The `UIApplication`, for application delegate callbacks.
    Application,
    /// An `NSNotification` with this name and object.
    Notification(&'static str, Subject),
}

/// Who receives a lifecycle message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Receiver {
    AppDelegate,
    Object(u64),
}

/// A message for the main thread to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub receiver: Receiver,
    pub selector: Vec<u8>,
    pub argument: Argument,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    State(AppState),
    Delegate(&'static [u8]),
    Post(&'static str, Subject),
    /// The screen now shows this.
    Show(Screen),
}

/// One transition: the state the app has during the callbacks, the delegate
/// callback, the application notification, and the scene notification.
type Transition = (AppState, &'static [u8], &'static str, &'static str);

const RESIGN: Transition = (
    AppState::Active,
    b"applicationWillResignActive:",
    "UIApplicationWillResignActiveNotification",
    "UISceneWillDeactivateNotification",
);
const ENTER_BACKGROUND: Transition = (
    AppState::Background,
    b"applicationDidEnterBackground:",
    "UIApplicationDidEnterBackgroundNotification",
    "UISceneDidEnterBackgroundNotification",
);
const ENTER_FOREGROUND: Transition = (
    AppState::Background,
    b"applicationWillEnterForeground:",
    "UIApplicationWillEnterForegroundNotification",
    "UISceneWillEnterForegroundNotification",
);
const BECOME_ACTIVE: Transition = (
    AppState::Active,
    b"applicationDidBecomeActive:",
    "UIApplicationDidBecomeActiveNotification",
    "UISceneDidActivateNotification",
);

/// The app's lifecycle state and the callbacks still to deliver.
#[derive(Debug, Default)]
pub struct Lifecycle {
    state: AppState,
    screen: Screen,
    /// Scripted events and their delays after the first frame, in seconds.
    script: VecDeque<(f64, LifecycleEvent)>,
    first_frame_at: Option<u64>,
    commands: VecDeque<LifecycleEvent>,
    steps: VecDeque<Step>,
    messages: VecDeque<Message>,
    /// The app declares `UIApplicationSceneManifest`.
    scenes: bool,
    /// Screens the device has switched to, for the host to show.
    shown: VecDeque<Screen>,
}

impl Lifecycle {
    pub fn new(script: Vec<(f64, LifecycleEvent)>, scenes: bool) -> Self {
        Self {
            script: script.into(),
            scenes,
            ..Self::default()
        }
    }

    pub fn state(&self) -> AppState {
        self.state
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    /// Display links stop while the app is in the background.
    pub fn display_suspended(&self) -> bool {
        self.state == AppState::Background || self.screen == Screen::Terminated
    }

    /// The app finished launching: UIKit makes it active.
    pub fn launched(&mut self) {
        self.transition(BECOME_ACTIVE);
    }

    /// An event from the preview window.
    pub fn command(&mut self, event: LifecycleEvent) {
        self.commands.push_back(event);
    }

    /// Whether every scripted event and callback has been delivered.
    pub fn idle(&self) -> bool {
        self.script.is_empty()
            && self.commands.is_empty()
            && self.steps.is_empty()
            && self.messages.is_empty()
    }

    /// Whether the main thread has lifecycle work at `now`; scripted events
    /// wait for the first frame.
    pub fn has_work(&self, now: u64, first_frame: bool) -> bool {
        !self.messages.is_empty()
            || !self.steps.is_empty()
            || !self.commands.is_empty()
            || match (self.first_frame_at, self.script.front()) {
                (_, None) => false,
                (None, Some(_)) => first_frame,
                (Some(start), Some((delay, _))) => start + seconds(*delay) <= now,
            }
    }

    /// When the next scripted event is due.
    pub fn next_deadline(&self) -> Option<u64> {
        let start = self.first_frame_at?;
        self.script.front().map(|(delay, _)| start + seconds(*delay))
    }

    /// The next message to send, applying state changes on the way.
    /// `observers` are the notification center's observers when a
    /// notification is posted.
    pub fn next(
        &mut self,
        now: u64,
        first_frame: bool,
        observers: &[NotificationObserver],
    ) -> Option<Message> {
        if first_frame && self.first_frame_at.is_none() {
            self.first_frame_at = Some(now);
        }
        loop {
            if let Some(message) = self.messages.pop_front() {
                return Some(message);
            }
            if let Some(step) = self.steps.pop_front() {
                self.step(step, observers);
                continue;
            }
            let event = self.commands.pop_front().or_else(|| {
                let start = self.first_frame_at?;
                let (delay, _) = self.script.front()?;
                (start + seconds(*delay) <= now).then(|| self.script.pop_front().map(|(_, event)| event))?
            })?;
            self.event(event);
        }
    }

    /// Screens the device switched to since the last call.
    pub fn take_shown(&mut self) -> Option<Screen> {
        self.shown.pop_front()
    }

    fn event(&mut self, event: LifecycleEvent) {
        let Some(next) = self.screen.after(event) else {
            eprintln!("Lifecycle: {event:?} does nothing on the {:?} screen.", self.screen);
            return;
        };
        let was_foreground = self.state != AppState::Background;
        match next {
            Screen::App => {
                self.transition(ENTER_FOREGROUND);
                self.transition(BECOME_ACTIVE);
            }
            Screen::Terminated => {
                if was_foreground {
                    self.transition(RESIGN);
                    self.transition(ENTER_BACKGROUND);
                }
                self.steps.extend([
                    Step::Delegate(b"applicationWillTerminate:"),
                    Step::Post("UIApplicationWillTerminateNotification", Subject::Application),
                ]);
                if self.scenes {
                    self.steps
                        .push_back(Step::Post("UISceneDidDisconnectNotification", Subject::Scene));
                }
            }
            Screen::Home | Screen::Locked { .. } if was_foreground => {
                self.transition(RESIGN);
                self.transition(ENTER_BACKGROUND);
            }
            Screen::Home | Screen::Locked { .. } => {}
        }
        self.steps.push_back(Step::Show(next));
    }

    fn transition(&mut self, (state, delegate, application, scene): Transition) {
        self.steps.push_back(Step::State(state));
        // UIKit tells the scene first, then the application.
        if self.scenes {
            self.steps.push_back(Step::Post(scene, Subject::Scene));
        }
        self.steps.push_back(Step::Delegate(delegate));
        self.steps.push_back(Step::Post(application, Subject::Application));
        // The app is inactive between resigning and entering the background,
        // and between entering the foreground and becoming active.
        if matches!(delegate, b"applicationWillResignActive:" | b"applicationWillEnterForeground:") {
            self.steps.push_back(Step::State(AppState::Inactive));
        }
    }

    fn step(&mut self, step: Step, observers: &[NotificationObserver]) {
        match step {
            Step::State(state) => self.state = state,
            Step::Delegate(selector) => self.messages.push_back(Message {
                receiver: Receiver::AppDelegate,
                selector: selector.to_vec(),
                argument: Argument::Application,
            }),
            Step::Post(name, subject) => {
                // Observers registered when the notification is posted
                // receive it, in registration order. Ycode keeps no
                // object filter for its synthetic application and scene.
                for observer in observers {
                    if observer.name == name.as_bytes() && !observer.selector.is_empty() {
                        self.messages.push_back(Message {
                            receiver: Receiver::Object(observer.observer),
                            selector: observer.selector.clone(),
                            argument: Argument::Notification(name, subject),
                        });
                    }
                }
            }
            Step::Show(screen) => {
                self.screen = screen;
                let line = match screen {
                    Screen::App => "Lifecycle: the app is in front and active.",
                    Screen::Home => "Lifecycle: the app is in the background; the home screen is showing.",
                    Screen::Locked { .. } => "Lifecycle: the device is locked.",
                    Screen::Terminated => "Lifecycle: the app was terminated.",
                };
                eprintln!("{line}");
                self.shown.push_back(screen);
            }
        }
    }
}

fn seconds(value: f64) -> u64 {
    (value * 1e9) as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observer(observer: u64, name: &str) -> NotificationObserver {
        NotificationObserver {
            observer,
            selector: b"changed:".to_vec(),
            name: name.as_bytes().to_vec(),
            object: 0,
        }
    }

    /// Runs the lifecycle until it has no message ready, recording each
    /// message with the state the app sees then.
    fn drain(lifecycle: &mut Lifecycle, now: u64, observers: &[NotificationObserver]) -> Vec<String> {
        // Scripted events start at the first frame, at time 10.
        let first_frame = now >= 10;
        let mut out = Vec::new();
        while let Some(message) = lifecycle.next(now, first_frame, observers) {
            let what = match message.argument {
                Argument::Application => String::from_utf8_lossy(&message.selector).into_owned(),
                Argument::Notification(name, _) => name.to_owned(),
            };
            out.push(format!("{what} {}", lifecycle.state().raw()));
        }
        out
    }

    #[test]
    fn parses_scripts() {
        assert_eq!(
            parse_script("home; 2s:open;2.5s:lock;3s:unlock;quit").unwrap(),
            vec![
                (0.0, LifecycleEvent::Home),
                (2.0, LifecycleEvent::Open),
                (2.5, LifecycleEvent::Lock),
                (3.0, LifecycleEvent::Unlock),
                (0.0, LifecycleEvent::Terminate),
            ]
        );
        assert!(parse_script("sleep").is_err());
        assert!(parse_script("-1s:home").is_err());
    }

    #[test]
    fn follows_the_ios_callback_order() {
        let observers = [
            observer(1, "UIApplicationWillResignActiveNotification"),
            observer(1, "UIApplicationDidEnterBackgroundNotification"),
            observer(1, "UIApplicationWillEnterForegroundNotification"),
            observer(1, "UIApplicationDidBecomeActiveNotification"),
            observer(1, "UISceneWillDeactivateNotification"),
        ];
        let mut lifecycle = Lifecycle::new(parse_script("home;1s:open").unwrap(), false);
        assert_eq!(lifecycle.state(), AppState::Inactive);
        lifecycle.launched();
        assert_eq!(
            drain(&mut lifecycle, 0, &observers),
            ["applicationDidBecomeActive: 0", "UIApplicationDidBecomeActiveNotification 0"]
        );
        assert_eq!(
            drain(&mut lifecycle, 10, &observers),
            [
                "applicationWillResignActive: 0",
                "UIApplicationWillResignActiveNotification 0",
                "applicationDidEnterBackground: 2",
                "UIApplicationDidEnterBackgroundNotification 2",
            ]
        );
        assert_eq!(lifecycle.take_shown(), Some(Screen::Home));
        assert!(lifecycle.display_suspended());
        assert_eq!(lifecycle.next_deadline(), Some(1_000_000_010));
        assert!(!lifecycle.has_work(1_000_000_009, true));
        assert!(lifecycle.has_work(1_000_000_010, true));
        assert_eq!(
            drain(&mut lifecycle, 1_000_000_010, &observers),
            [
                "applicationWillEnterForeground: 2",
                "UIApplicationWillEnterForegroundNotification 2",
                "applicationDidBecomeActive: 0",
                "UIApplicationDidBecomeActiveNotification 0",
            ]
        );
        assert_eq!(lifecycle.take_shown(), Some(Screen::App));
        assert!(lifecycle.idle());
    }

    #[test]
    fn tells_scenes_before_the_application() {
        let observers = [
            observer(1, "UIApplicationWillResignActiveNotification"),
            observer(2, "UISceneWillDeactivateNotification"),
        ];
        let mut lifecycle = Lifecycle::new(Vec::new(), true);
        lifecycle.command(LifecycleEvent::Lock);
        assert_eq!(
            drain(&mut lifecycle, 0, &observers),
            [
                "UISceneWillDeactivateNotification 0",
                "applicationWillResignActive: 0",
                "UIApplicationWillResignActiveNotification 0",
                "applicationDidEnterBackground: 2",
            ]
        );
        assert_eq!(lifecycle.screen(), Screen::Locked { home: false });
        // Unlocking returns to the app; locking at home sends nothing.
        lifecycle.command(LifecycleEvent::Unlock);
        drain(&mut lifecycle, 0, &observers);
        assert_eq!(lifecycle.screen(), Screen::App);
        lifecycle.command(LifecycleEvent::Home);
        lifecycle.command(LifecycleEvent::Lock);
        drain(&mut lifecycle, 0, &observers);
        assert_eq!(lifecycle.screen(), Screen::Locked { home: true });
        lifecycle.command(LifecycleEvent::Home);
        assert!(drain(&mut lifecycle, 0, &observers).is_empty());
        assert_eq!(lifecycle.screen(), Screen::Home);
    }

    #[test]
    fn terminating_a_foreground_app_backgrounds_it_first() {
        let mut lifecycle = Lifecycle::new(Vec::new(), false);
        lifecycle.launched();
        drain(&mut lifecycle, 0, &[]);
        lifecycle.command(LifecycleEvent::Terminate);
        assert_eq!(
            drain(&mut lifecycle, 0, &[]),
            [
                "applicationWillResignActive: 0",
                "applicationDidEnterBackground: 2",
                "applicationWillTerminate: 2",
            ]
        );
        assert_eq!(lifecycle.screen(), Screen::Terminated);
        lifecycle.command(LifecycleEvent::Open);
        assert!(drain(&mut lifecycle, 0, &[]).is_empty());
    }
}
