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

/// The scene configuration UIKit connects at launch: the first
/// `UIWindowSceneSessionRoleApplication` entry of `UIApplicationSceneManifest`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SceneConfiguration {
    /// `UISceneDelegateClassName`, such as `Runner.SceneDelegate`.
    pub delegate_class: Option<String>,
    /// `UISceneStoryboardFile`, whose initial view controller becomes the
    /// root of the scene's window.
    pub storyboard: Option<String>,
}

impl SceneConfiguration {
    /// The configuration in an app's Info.plist, or `None` for an app without
    /// a scene manifest, which keeps the app-based life cycle.
    pub fn from_info_plist(info: &plist::Dictionary) -> Option<Self> {
        let manifest = info.get("UIApplicationSceneManifest")?.as_dictionary()?;
        let entry = manifest
            .get("UISceneConfigurations")
            .and_then(plist::Value::as_dictionary)
            .and_then(|roles| roles.get("UIWindowSceneSessionRoleApplication"))
            .and_then(plist::Value::as_array)
            .and_then(|entries| entries.first())
            .and_then(plist::Value::as_dictionary);
        let text = |key: &str| {
            entry
                .and_then(|entry| entry.get(key))
                .and_then(plist::Value::as_string)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        Some(Self {
            delegate_class: text("UISceneDelegateClassName"),
            storyboard: text("UISceneStoryboardFile"),
        })
    }
}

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
    /// The `UIWindowScene`, for scene delegate callbacks.
    Scene,
    /// An `NSNotification` with this name and object.
    Notification(&'static str, Subject),
}

/// Who receives a lifecycle message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Receiver {
    AppDelegate,
    SceneDelegate,
    Object(u64),
    /// A block observer (`addObserverForName:object:queue:usingBlock:`),
    /// called with the notification.
    Block(u64),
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
    SceneDelegate(&'static [u8]),
    Post(&'static str, Subject),
    /// The screen now shows this.
    Show(Screen),
}

/// One transition: the state the app has during the callbacks, the
/// application delegate callback, the application notification, the scene
/// notification, and the scene delegate callback.
type Transition = (AppState, &'static [u8], &'static str, &'static str, &'static [u8]);

const RESIGN: Transition = (
    AppState::Active,
    b"applicationWillResignActive:",
    "UIApplicationWillResignActiveNotification",
    "UISceneWillDeactivateNotification",
    b"sceneWillResignActive:",
);
const ENTER_BACKGROUND: Transition = (
    AppState::Background,
    b"applicationDidEnterBackground:",
    "UIApplicationDidEnterBackgroundNotification",
    "UISceneDidEnterBackgroundNotification",
    b"sceneDidEnterBackground:",
);
const ENTER_FOREGROUND: Transition = (
    AppState::Background,
    b"applicationWillEnterForeground:",
    "UIApplicationWillEnterForegroundNotification",
    "UISceneWillEnterForegroundNotification",
    b"sceneWillEnterForeground:",
);
const BECOME_ACTIVE: Transition = (
    AppState::Active,
    b"applicationDidBecomeActive:",
    "UIApplicationDidBecomeActiveNotification",
    "UISceneDidActivateNotification",
    b"sceneDidBecomeActive:",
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
    /// A scene delegate receives the life cycle callbacks in place of the
    /// application delegate, as UIKit does for scene-based apps.
    scene_delegate: bool,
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

    /// The app finished launching: UIKit makes it active. A scene with a
    /// delegate enters the foreground first.
    pub fn launched(&mut self) {
        if self.scene_delegate {
            self.transition(ENTER_FOREGROUND);
        }
        self.transition(BECOME_ACTIVE);
    }

    /// UIKit connected the app's scene to a scene delegate, which hears about
    /// the scene's life cycle from now on, and posts
    /// `UISceneWillConnectNotification`.
    pub fn scene_connected(&mut self, delegate: bool) {
        self.scenes = true;
        self.scene_delegate = delegate;
        self.steps
            .push_back(Step::Post("UISceneWillConnectNotification", Subject::Scene));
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
                if self.scene_delegate {
                    self.steps.push_back(Step::SceneDelegate(b"sceneDidDisconnect:"));
                }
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

    fn transition(&mut self, (state, delegate, application, scene, scene_callback): Transition) {
        self.steps.push_back(Step::State(state));
        // UIKit tells the scene first, then the application. A scene-based
        // app's scene delegate gets the callback; its application delegate
        // does not.
        if self.scene_delegate {
            self.steps.push_back(Step::SceneDelegate(scene_callback));
        }
        if self.scenes {
            self.steps.push_back(Step::Post(scene, Subject::Scene));
        }
        if !self.scene_delegate {
            self.steps.push_back(Step::Delegate(delegate));
        }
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
            Step::SceneDelegate(selector) => self.messages.push_back(Message {
                receiver: Receiver::SceneDelegate,
                selector: selector.to_vec(),
                argument: Argument::Scene,
            }),
            Step::Post(name, subject) => {
                // Observers registered when the notification is posted
                // receive it, in registration order. Ycode keeps no
                // object filter for its synthetic application and scene.
                // Observers registered without a name hear every notification.
                for observer in observers {
                    if !observer.name.is_empty() && observer.name != name.as_bytes() {
                        continue;
                    }
                    let (receiver, selector) = if observer.block != 0 {
                        (Receiver::Block(observer.block), Vec::new())
                    } else if !observer.selector.is_empty() {
                        (Receiver::Object(observer.observer), observer.selector.clone())
                    } else {
                        continue;
                    };
                    self.messages.push_back(Message {
                        receiver,
                        selector,
                        argument: Argument::Notification(name, subject),
                    });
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
            block: 0,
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
                Argument::Application | Argument::Scene => {
                    String::from_utf8_lossy(&message.selector).into_owned()
                }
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
    fn scene_delegates_replace_the_application_delegate() {
        let observers = [
            observer(1, "UISceneWillConnectNotification"),
            observer(1, "UIApplicationDidBecomeActiveNotification"),
            observer(2, "UISceneDidActivateNotification"),
        ];
        let mut lifecycle = Lifecycle::new(parse_script("terminate").unwrap(), true);
        lifecycle.scene_connected(true);
        lifecycle.launched();
        assert_eq!(
            drain(&mut lifecycle, 0, &observers),
            [
                "UISceneWillConnectNotification 1",
                "sceneWillEnterForeground: 2",
                "sceneDidBecomeActive: 0",
                "UISceneDidActivateNotification 0",
                "UIApplicationDidBecomeActiveNotification 0",
            ]
        );
        let messages = drain(&mut lifecycle, 10, &observers);
        assert_eq!(
            messages,
            [
                "sceneWillResignActive: 0",
                "sceneDidEnterBackground: 2",
                "applicationWillTerminate: 2",
                "sceneDidDisconnect: 2",
            ]
        );
        assert_eq!(lifecycle.screen(), Screen::Terminated);
    }

    #[test]
    fn reads_the_application_scene_configuration() {
        let manifest = plist::Value::from_reader_xml(
            r#"<plist version="1.0"><dict>
            <key>UIApplicationSceneManifest</key><dict>
              <key>UISceneConfigurations</key><dict>
                <key>UIWindowSceneSessionRoleApplication</key><array><dict>
                  <key>UISceneDelegateClassName</key><string>Runner.SceneDelegate</string>
                  <key>UISceneStoryboardFile</key><string>Main</string>
                </dict></array>
              </dict>
            </dict></dict></plist>"#
                .as_bytes(),
        )
        .unwrap();
        let configuration =
            SceneConfiguration::from_info_plist(manifest.as_dictionary().unwrap()).unwrap();
        assert_eq!(configuration.delegate_class.as_deref(), Some("Runner.SceneDelegate"));
        assert_eq!(configuration.storyboard.as_deref(), Some("Main"));
        assert_eq!(SceneConfiguration::from_info_plist(&plist::Dictionary::new()), None);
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
