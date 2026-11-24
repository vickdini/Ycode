//! What the preview screen shows besides the app: the home screen while the
//! app is in the background, a dark screen while the device is locked, and
//! the zoom between the app's icon and the app. The preview sends the matching
//! lifecycle events to the app; see `simulator_lifecycle`.

use std::path::Path;
use std::time::{Duration, Instant};

use crate::{
    simulator_canvas::RenderedFrame,
    simulator_device::{DeviceOrientation, DeviceProfile},
    simulator_home::{self, HomeApp},
    simulator_lifecycle::{LifecycleEvent, Screen},
};

/// How long the zoom between the icon and the app takes.
const ZOOM: Duration = Duration::from_millis(350);

/// What to put on the preview screen.
#[derive(Debug)]
pub enum Show {
    /// The app's latest frame.
    App,
    /// This frame instead of the app.
    Frame(RenderedFrame),
    /// What the screen already shows.
    Keep,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    App,
    Home { badge: i64, orientation: DeviceOrientation },
    Locked { orientation: DeviceOrientation },
    Zoom,
}

pub struct Springboard {
    screen: Screen,
    app: HomeApp,
    profile: DeviceProfile,
    /// A zoom in progress: when it started, and whether it opens the app.
    zoom: Option<(Instant, bool)>,
    home: Option<((i64, DeviceOrientation), RenderedFrame)>,
    shown: Option<Shown>,
    /// The frame on screen when it isn't the app's.
    current: Option<RenderedFrame>,
}

impl Springboard {
    pub fn new(app_path: &Path, profile: DeviceProfile) -> Self {
        Self {
            screen: Screen::App,
            app: HomeApp::from_bundle(Some(app_path)),
            profile,
            zoom: None,
            home: None,
            shown: None,
            current: None,
        }
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    /// Whether the app's own frame is on screen and takes touches.
    pub fn shows_app(&self) -> bool {
        self.screen == Screen::App && self.zoom.is_none()
    }

    /// The status bar uses light content over the wallpaper.
    pub fn light_status_bar(&self) -> bool {
        self.screen != Screen::App || self.zoom.is_some()
    }

    /// A locked device's screen is off, without a status bar.
    pub fn system_ui(&self) -> bool {
        !matches!(self.screen, Screen::Locked { .. })
    }

    pub fn animating(&self) -> bool {
        self.zoom.is_some()
    }

    /// The frame on screen when it isn't the app's.
    pub fn current(&self) -> Option<&RenderedFrame> {
        self.current.as_ref()
    }

    /// Applies `event` from the Device menu or a tap, returning what to tell
    /// the user, or `None` when it does nothing.
    pub fn event(&mut self, event: LifecycleEvent) -> Option<&'static str> {
        let next = self.screen.after(event)?;
        self.zoom = match (self.screen, next) {
            (Screen::App, Screen::Home) => Some((Instant::now(), false)),
            (Screen::Home, Screen::App) => Some((Instant::now(), true)),
            _ => None,
        };
        self.screen = next;
        Some(match next {
            Screen::App => "The app is in front.",
            Screen::Home => "Home: the app is in the background.",
            Screen::Locked { .. } => "Locked: press Home or Lock to unlock.",
            Screen::Terminated => "The app quit.",
        })
    }

    /// A tap on the home screen at a logical point: opening the app when it
    /// hits the icon.
    pub fn tap(&mut self, point: (f64, f64), orientation: DeviceOrientation) -> Option<LifecycleEvent> {
        let icon = simulator_home::icon_rect(self.profile, orientation);
        // The label under the icon opens it too.
        let target = icon.expand2(eframe::egui::vec2(8.0, 0.0)).with_max_y(icon.max.y + 22.0);
        (self.screen == Screen::Home
            && self.zoom.is_none()
            && target.contains(eframe::egui::pos2(point.0 as f32, point.1 as f32)))
        .then_some(LifecycleEvent::Open)
    }

    fn home_frame(&mut self, orientation: DeviceOrientation, badge: i64) -> Option<&RenderedFrame> {
        let key = (badge, orientation);
        if self.home.as_ref().map(|(cached, _)| *cached) != Some(key) {
            let frame = simulator_home::render(self.profile, orientation, &self.app, badge).ok()?;
            self.home = Some((key, frame));
        }
        self.home.as_ref().map(|(_, frame)| frame)
    }

    /// What the screen should show now. `new_app_frame` says whether the app
    /// drew since the last call.
    pub fn display(
        &mut self,
        app: Option<&RenderedFrame>,
        orientation: DeviceOrientation,
        new_app_frame: bool,
        badge: i64,
    ) -> Show {
        if let Some((started, opening)) = self.zoom {
            let t = started.elapsed().as_secs_f32() / ZOOM.as_secs_f32();
            if t >= 1.0 {
                self.zoom = None;
            } else if let Some(app) = app {
                let scale = self.profile.display_scale() as f32;
                let icon = simulator_home::icon_rect(self.profile, orientation);
                let frame = self.home_frame(orientation, badge).and_then(|home| {
                    simulator_home::launch_frame(home, app, icon, scale, if opening { t } else { 1.0 - t })
                });
                if let Some(frame) = frame {
                    self.shown = Some(Shown::Zoom);
                    self.current = Some(frame.clone());
                    return Show::Frame(frame);
                }
                self.zoom = None;
            } else {
                self.zoom = None;
            }
        }
        let wanted = match self.screen {
            Screen::App | Screen::Terminated => Shown::App,
            Screen::Home => Shown::Home { badge, orientation },
            Screen::Locked { .. } => Shown::Locked { orientation },
        };
        if self.shown == Some(wanted) && !(wanted == Shown::App && new_app_frame) {
            return Show::Keep;
        }
        self.shown = Some(wanted);
        let frame = match wanted {
            Shown::App | Shown::Zoom => {
                self.current = None;
                return Show::App;
            }
            Shown::Home { .. } => match self.home_frame(orientation, badge) {
                Some(frame) => frame.clone(),
                None => return Show::Keep,
            },
            Shown::Locked { .. } => {
                let [width, height] = orientation
                    .logical_size(self.profile)
                    .map(|value| (value * self.profile.display_scale()).round() as u32);
                RenderedFrame {
                    width,
                    height,
                    pixels: [0, 0, 0, 255].repeat((width * height) as usize),
                    frame_number: 0,
                    draw_ops: 0,
                    text_glyphs: 0,
                }
            }
        };
        self.current = Some(frame.clone());
        Show::Frame(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goes_home_locks_and_opens_from_the_icon() {
        let profile = DeviceProfile::default();
        let portrait = DeviceOrientation::Portrait;
        let mut board = Springboard::new(Path::new("/nonexistent/App.app"), profile);
        let app = simulator_home::render(profile, portrait, &HomeApp::default(), 0).unwrap();
        assert!(matches!(board.display(Some(&app), portrait, true, 0), Show::App));
        assert!(matches!(board.display(Some(&app), portrait, false, 0), Show::Keep));
        assert!(board.event(LifecycleEvent::Home).is_some());
        assert!(board.animating() && !board.shows_app());
        assert!(matches!(board.display(Some(&app), portrait, false, 0), Show::Frame(_)));
        board.zoom = None;
        assert!(matches!(board.display(Some(&app), portrait, false, 2), Show::Frame(_)));
        assert!(matches!(board.display(Some(&app), portrait, false, 2), Show::Keep));
        // Taps miss everything but the icon.
        assert_eq!(board.tap((300.0, 600.0), portrait), None);
        let icon = simulator_home::icon_rect(profile, portrait).center();
        assert_eq!(board.tap((icon.x.into(), icon.y.into()), portrait), Some(LifecycleEvent::Open));
        assert!(board.event(LifecycleEvent::Lock).is_some());
        assert!(!board.system_ui());
        let Show::Frame(dark) = board.display(Some(&app), portrait, false, 2) else {
            panic!("expected the locked screen");
        };
        assert!(dark.pixels.chunks(4).all(|pixel| pixel == [0, 0, 0, 255]));
        assert_eq!(board.tap((icon.x.into(), icon.y.into()), portrait), None);
        board.event(LifecycleEvent::Unlock);
        assert_eq!(board.screen(), Screen::Home);
        board.event(LifecycleEvent::Open);
        board.zoom = None;
        assert!(matches!(board.display(Some(&app), portrait, false, 2), Show::App));
        assert!(board.shows_app());
    }
}
