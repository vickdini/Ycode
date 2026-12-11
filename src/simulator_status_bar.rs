//! What the status bar shows: the style and visibility the app asks for,
//! the appearance, and overrides of its time, network, and battery like
//! `xcrun simctl status_bar <device> override`.
//!
//! The simulator records the app's wishes here as UIKit learns them: the
//! root view controller's `preferredStatusBarStyle` and
//! `prefersStatusBarHidden` after `setNeedsStatusBarAppearanceUpdate`, or
//! `-[UIApplication setStatusBarStyle:]` and `setStatusBarHidden:` when the
//! Info.plist turns view controller based appearance off, and Info.plist's
//! `UIStatusBarHidden` and `UIStatusBarStyle` at launch. The device layer
//! (simulator_bezel.rs) reads a [`Look`] to draw it.
//!
//! Overrides come from `YCODE_STATUS_BAR` (or the device's `status-bar`
//! setting), `ycode device status-bar`, and the MCP `status_bar` command,
//! written as comma-separated `key=value` pairs with simctl's flag names:
//! `time=9:41,dataNetwork=wifi,wifiMode=active,wifiBars=3,cellularMode=active,
//! cellularBars=4,operatorName=Carrier,batteryState=charged,batteryLevel=100`.

use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

use crate::simulator_settings::{Appearance, GuestSettings, TimeZone};

/// `UIStatusBarStyle`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Style {
    /// Dark content in the light appearance, light content in the dark.
    #[default]
    Default,
    LightContent,
    DarkContent,
}

impl Style {
    pub fn from_raw(value: u64) -> Self {
        match value {
            1 => Self::LightContent,
            3 => Self::DarkContent,
            _ => Self::Default,
        }
    }

    pub fn raw(self) -> u64 {
        match self {
            Self::Default => 0,
            Self::LightContent => 1,
            Self::DarkContent => 3,
        }
    }

    /// The Info.plist `UIStatusBarStyle` names.
    pub fn from_plist(name: &str) -> Option<Self> {
        match name {
            "UIStatusBarStyleDefault" => Some(Self::Default),
            "UIStatusBarStyleLightContent" => Some(Self::LightContent),
            "UIStatusBarStyleDarkContent" => Some(Self::DarkContent),
            _ => None,
        }
    }
}

const DATA_NETWORKS: [&str; 11] = ["hide", "wifi", "3g", "4g", "lte", "lte-a", "lte+", "5g", "5g+", "5g-uwb", "5g-uc"];
const WIFI_MODES: [&str; 3] = ["searching", "failed", "active"];
const CELLULAR_MODES: [&str; 4] = ["notSupported", "searching", "failed", "active"];
const BATTERY_STATES: [&str; 3] = ["charging", "charged", "discharging"];

/// Status bar overrides, as `simctl status_bar override` takes them. Unset
/// values show what the simulator shows by default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Overrides {
    pub time: Option<String>,
    pub data_network: Option<&'static str>,
    pub wifi_mode: Option<&'static str>,
    pub wifi_bars: Option<u8>,
    pub cellular_mode: Option<&'static str>,
    pub cellular_bars: Option<u8>,
    pub operator_name: Option<String>,
    pub battery_state: Option<&'static str>,
    pub battery_level: Option<u8>,
}

fn choice(key: &str, value: &str, choices: &[&'static str]) -> Result<&'static str, String> {
    choices
        .iter()
        .find(|choice| choice.eq_ignore_ascii_case(value))
        .copied()
        .ok_or_else(|| format!("{key} must be one of {}.", choices.join(", ")))
}

fn number(key: &str, value: &str, max: u8) -> Result<u8, String> {
    value
        .parse::<u8>()
        .ok()
        .filter(|&number| number <= max)
        .ok_or_else(|| format!("{key} must be 0-{max}."))
}

impl Overrides {
    /// The overrides' names, as simctl's flags without the dashes.
    pub const KEYS: [&'static str; 9] = [
        "time",
        "dataNetwork",
        "wifiMode",
        "wifiBars",
        "cellularMode",
        "cellularBars",
        "operatorName",
        "batteryState",
        "batteryLevel",
    ];

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Sets one override; `key` is a simctl flag name, with or without its
    /// dashes, case-insensitive.
    pub fn set(&mut self, key: &str, value: &str) -> Result<(), String> {
        let name = key.trim().trim_start_matches('-');
        let canonical = Self::KEYS
            .iter()
            .find(|known| known.eq_ignore_ascii_case(name))
            .ok_or_else(|| format!("Unknown status bar override {key:?}. Use one of: {}.", Self::KEYS.join(", ")))?;
        let value = value.trim();
        match *canonical {
            "time" => self.time = Some(value.to_owned()),
            "dataNetwork" => self.data_network = Some(choice(canonical, value, &DATA_NETWORKS)?),
            "wifiMode" => self.wifi_mode = Some(choice(canonical, value, &WIFI_MODES)?),
            "wifiBars" => self.wifi_bars = Some(number(canonical, value, 3)?),
            "cellularMode" => self.cellular_mode = Some(choice(canonical, value, &CELLULAR_MODES)?),
            "cellularBars" => self.cellular_bars = Some(number(canonical, value, 4)?),
            "operatorName" => self.operator_name = Some(value.to_owned()),
            "batteryState" => self.battery_state = Some(choice(canonical, value, &BATTERY_STATES)?),
            "batteryLevel" => self.battery_level = Some(number(canonical, value, 100)?),
            _ => unreachable!(),
        }
        Ok(())
    }

    /// Parses `key=value` pairs separated by commas, such as the
    /// `YCODE_STATUS_BAR` variable holds.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut overrides = Self::default();
        for pair in spec.split(',').map(str::trim).filter(|pair| !pair.is_empty()) {
            let (key, value) = pair
                .split_once('=')
                .ok_or_else(|| format!("{pair:?} is not a key=value status bar override."))?;
            overrides.set(key, value)?;
        }
        Ok(overrides)
    }

    /// Parses simctl's arguments: `--time 9:41 --batteryLevel 50 …`.
    pub fn parse_flags(args: &[&str]) -> Result<Self, String> {
        let mut overrides = Self::default();
        let mut rest = args;
        while let [flag, value, tail @ ..] = rest {
            if !flag.starts_with("--") {
                return Err(format!("Expected a --flag, found {flag:?}."));
            }
            overrides.set(flag, value)?;
            rest = tail;
        }
        if let [flag] = rest {
            return Err(format!("{flag} needs a value."));
        }
        if overrides.is_empty() {
            return Err("Give at least one override.".into());
        }
        Ok(overrides)
    }

    /// Adds `other`'s overrides to these, as a second `simctl status_bar
    /// override` call does.
    pub fn merge(&mut self, other: &Self) {
        macro_rules! take {
            ($($field:ident),*) => {$(if other.$field.is_some() { self.$field = other.$field.clone(); })*};
        }
        take!(time, data_network, wifi_mode, wifi_bars, cellular_mode, cellular_bars, operator_name, battery_state, battery_level);
    }

    /// The `key=value,…` form [`parse`](Self::parse) reads.
    pub fn to_spec(&self) -> String {
        let mut pairs = Vec::new();
        let mut push = |key: &str, value: Option<String>| {
            if let Some(value) = value {
                pairs.push(format!("{key}={value}"));
            }
        };
        push("time", self.time.clone());
        push("dataNetwork", self.data_network.map(str::to_owned));
        push("wifiMode", self.wifi_mode.map(str::to_owned));
        push("wifiBars", self.wifi_bars.map(|n| n.to_string()));
        push("cellularMode", self.cellular_mode.map(str::to_owned));
        push("cellularBars", self.cellular_bars.map(|n| n.to_string()));
        push("operatorName", self.operator_name.clone());
        push("batteryState", self.battery_state.map(str::to_owned));
        push("batteryLevel", self.battery_level.map(|n| n.to_string()));
        pairs.join(",")
    }

    /// One line per override, as `simctl status_bar list` prints them.
    pub fn describe(&self) -> String {
        if self.is_empty() {
            return "No status bar overrides.".into();
        }
        self.to_spec().split(',').map(|pair| pair.replacen('=', ": ", 1)).collect::<Vec<_>>().join("\n")
    }
}

/// Everything the status bar's look depends on.
#[derive(Clone, Debug, PartialEq)]
struct State {
    style: Style,
    hidden: bool,
    dark: bool,
    time_zone: TimeZone,
    twenty_four_hour: bool,
    /// The Info.plist's `UIRequiresFullScreen`.
    full_screen: bool,
    overrides: Overrides,
    /// The device's `status-bar` setting when it was last read (`None`
    /// without a device), and when.
    device_spec: Option<Option<String>>,
    device_read: Option<Instant>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

fn with_state<T>(change: impl FnOnce(&mut State) -> T) -> T {
    let mut guard = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let state = guard.get_or_insert_with(|| {
        let spec = std::env::var("YCODE_STATUS_BAR").ok();
        State {
            style: Style::Default,
            hidden: false,
            dark: false,
            time_zone: TimeZone::default(),
            twenty_four_hour: false,
            full_screen: false,
            overrides: spec
                .as_deref()
                .and_then(|spec| Overrides::parse(spec).map_err(|error| eprintln!("ycode: YCODE_STATUS_BAR: {error}")).ok())
                .unwrap_or_default(),
            // What the device held at launch, which `YCODE_STATUS_BAR`
            // carried in unless the variable was set already.
            device_spec: crate::devices::active_setting("status-bar"),
            device_read: Some(Instant::now()),
        }
    });
    change(state)
}

/// Picks up `ycode device status-bar` changes to the device the app runs
/// on, reading its setting at most once a second. A changed setting
/// replaces the overrides, as simctl's apply to a booted device at once.
fn follow_device(state: &mut State) {
    if state.device_read.is_some_and(|read| read.elapsed() < Duration::from_secs(1)) {
        return;
    }
    state.device_read = Some(Instant::now());
    let Some(spec) = crate::devices::active_setting("status-bar") else { return };
    if state.device_spec.as_ref().is_some_and(|seen| *seen != spec) {
        state.overrides = spec.as_deref().map_or(Ok(Overrides::default()), Overrides::parse).unwrap_or_default();
    }
    state.device_spec = Some(spec);
}

/// Starts a run: the app hasn't asked for anything yet. `style`,
/// `hidden`, and `full_screen` (`UIRequiresFullScreen`, which leaves out an
/// iPad's multitasking dots) come from the Info.plist.
pub fn reset_app(style: Style, hidden: bool, full_screen: bool) {
    with_state(|state| {
        state.style = style;
        state.hidden = hidden;
        state.full_screen = full_screen;
    });
}

pub fn set_app_style(style: Style) {
    with_state(|state| state.style = style);
}

pub fn set_app_hidden(hidden: bool) {
    with_state(|state| state.hidden = hidden);
}

pub fn app_style() -> Style {
    with_state(|state| state.style)
}

pub fn app_hidden() -> bool {
    with_state(|state| state.hidden)
}

/// The appearance and the clock's time zone and format.
pub fn set_settings(settings: &GuestSettings) {
    with_state(|state| {
        state.dark = settings.appearance == Appearance::Dark;
        state.time_zone = settings.time_zone.clone();
        state.twenty_four_hour = settings.uses_24_hour_clock();
    });
}

/// Adds overrides, as `simctl status_bar override` does.
pub fn add_overrides(overrides: &Overrides) {
    with_state(|state| state.overrides.merge(overrides));
}

pub fn clear_overrides() {
    with_state(|state| state.overrides = Overrides::default());
}

pub fn overrides() -> Overrides {
    with_state(|state| state.overrides.clone())
}

/// The cellular indicator.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Cellular {
    /// No cellular radio: nothing is shown.
    None,
    /// No SIM: four faint dots where the bars go, as the simulator shows
    /// without overrides.
    NoSim,
    /// Signal bars, of which `filled` are drawn solid.
    Bars { filled: u8 },
    /// A word instead of bars, such as "No Service" or "Searching".
    Text(&'static str),
}

/// What the device layer draws in the status bar.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Look {
    /// The app hid the status bar.
    pub hidden: bool,
    /// White content, for a dark background.
    pub light_content: bool,
    /// The time, as the status bar shows it, such as `9:41`.
    pub time: String,
    /// The date an iPad shows beside the time, such as `Tue Jan 9`.
    pub date: String,
    pub operator: Option<String>,
    pub cellular: Cellular,
    /// A network type instead of the Wi-Fi icon, such as `5G`.
    pub data_label: Option<String>,
    /// Wi-Fi bars from 0 to 3; `None` hides the Wi-Fi icon.
    pub wifi_bars: Option<u8>,
    /// Battery charge from 0 to 100.
    pub battery_level: u8,
    pub charging: bool,
    /// An iPad's multitasking dots show: the app doesn't require full screen.
    pub multitasking: bool,
}

const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// `9:41` or `21:41`, and `Tue Jan 9`, for `utc` seconds in the time zone.
fn clock(utc: i64, time_zone: &TimeZone, twenty_four_hour: bool) -> (String, String) {
    let local = utc + time_zone.at(utc).seconds_east;
    let days = local.div_euclid(86_400);
    let seconds = local.rem_euclid(86_400);
    let (hour, minute) = (seconds / 3600, seconds % 3600 / 60);
    let time = if twenty_four_hour {
        format!("{hour:02}:{minute:02}")
    } else {
        format!("{}:{minute:02}", (hour + 11) % 12 + 1)
    };
    let (_, month, day) = crate::simulator_settings::civil_from_days(days);
    let date = format!("{} {} {day}", WEEKDAYS[days.rem_euclid(7) as usize], MONTHS[month as usize - 1]);
    (time, date)
}

/// Reads an ISO 8601 date such as `2024-01-09T09:41:00Z` (or with an offset)
/// as seconds since 1970.
fn iso_date(text: &str) -> Option<i64> {
    let (date, time) = text.split_once('T')?;
    let mut parts = date.split('-');
    let year: i64 = parts.next()?.parse().ok()?;
    let month: u32 = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    let (clock, offset) = if let Some(clock) = time.strip_suffix('Z') {
        (clock, 0)
    } else if let Some(at) = time.rfind(['+', '-']) {
        let (clock, zone) = time.split_at(at);
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let zone = zone[1..].replace(':', "");
        let hours: i64 = zone.get(..2)?.parse().ok()?;
        let minutes: i64 = zone.get(2..).filter(|m| !m.is_empty()).map_or(Some(0), |m| m.parse().ok())?;
        (clock, sign * (hours * 3600 + minutes * 60))
    } else {
        (time, 0)
    };
    let mut fields = clock.split(':');
    let hour: i64 = fields.next()?.parse().ok()?;
    let minute: i64 = fields.next()?.parse().ok()?;
    let second: f64 = fields.next().map_or(Some(0.0), |s| s.parse().ok())?;
    let days = crate::simulator_settings::days_from_civil(year, month, day);
    Some(days * 86_400 + hour * 3600 + minute * 60 + second as i64 - offset)
}

impl Look {
    /// A hash of the look, to tell when it changes.
    pub fn key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.hash(&mut hasher);
        hasher.finish()
    }
}

/// The status bar's look now, at `utc` seconds since 1970 on the host's
/// clock. `cellular_radio` is whether the device has one: iPads in the
/// simulator show only Wi-Fi.
pub fn look(utc: i64, cellular_radio: bool) -> Look {
    with_state(|state| {
        follow_device(state);
        let overrides = &state.overrides;
        let light_content = match state.style {
            Style::Default => state.dark,
            Style::LightContent => true,
            Style::DarkContent => false,
        };
        let (mut time, mut date) = clock(utc, &state.time_zone, state.twenty_four_hour);
        if let Some(text) = &overrides.time {
            if let Some(at) = iso_date(text) {
                (time, date) = clock(at, &state.time_zone, state.twenty_four_hour);
            } else {
                time = text.clone();
            }
        }
        let cellular = if !cellular_radio {
            Cellular::None
        } else {
            match overrides.cellular_mode {
                Some("notSupported") => Cellular::None,
                Some("searching") => Cellular::Text("Searching"),
                Some("failed") => Cellular::Text("No Service"),
                None if overrides.cellular_bars.is_none() => Cellular::NoSim,
                _ => Cellular::Bars {
                    filled: overrides.cellular_bars.unwrap_or(4),
                },
            }
        };
        let data_label = match overrides.data_network {
            Some("hide") | Some("wifi") | None => None,
            Some(network) => Some(match network {
                "lte-a" => "LTE-A".to_owned(),
                "5g-uwb" => "5G UW".to_owned(),
                "5g-uc" => "5G UC".to_owned(),
                other => other.to_uppercase(),
            }),
        };
        let wifi_bars = match (overrides.data_network, overrides.wifi_mode) {
            (Some("hide"), _) | (_, Some("failed")) => None,
            (Some(network), _) if network != "wifi" => None,
            (_, Some("searching")) => Some(0),
            _ => Some(overrides.wifi_bars.unwrap_or(3)),
        };
        Look {
            hidden: state.hidden,
            light_content,
            time,
            date,
            operator: overrides.operator_name.clone().filter(|name| !name.is_empty()),
            cellular,
            data_label,
            wifi_bars,
            battery_level: overrides.battery_level.unwrap_or(100),
            charging: overrides.battery_state == Some("charging"),
            multitasking: !state.full_screen,
        }
    })
}

/// [`look`] at the host's current time.
pub fn look_now(cellular_radio: bool) -> Look {
    let utc = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64);
    look(utc, cellular_radio)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_simctl_overrides() {
        let flags = Overrides::parse_flags(&[
            "--time", "9:41", "--dataNetwork", "5g", "--wifiBars", "2", "--cellularMode", "active",
            "--cellularBars", "3", "--batteryState", "charging", "--batteryLevel", "50",
            "--operatorName", "Ycode",
        ])
        .unwrap();
        assert_eq!(flags.time.as_deref(), Some("9:41"));
        assert_eq!(flags.data_network, Some("5g"));
        assert_eq!(flags.battery_level, Some(50));
        let spec = flags.to_spec();
        assert_eq!(Overrides::parse(&spec).unwrap(), flags);
        assert!(Overrides::parse_flags(&["--wifiBars", "4"]).is_err());
        assert!(Overrides::parse_flags(&["--batteryState", "full"]).is_err());
        assert!(Overrides::parse_flags(&["--time"]).is_err());
        assert!(Overrides::parse_flags(&[]).is_err());
        assert!(Overrides::parse("color=red").is_err());
        let mut merged = Overrides::parse("time=9:41,batteryLevel=20").unwrap();
        merged.merge(&Overrides::parse("batteryLevel=80").unwrap());
        assert_eq!(merged.to_spec(), "time=9:41,batteryLevel=80");
    }

    #[test]
    fn formats_the_clock_and_iso_dates() {
        let utc = iso_date("2024-01-09T09:41:00Z").unwrap();
        let zone = TimeZone::named("UTC").unwrap();
        assert_eq!(clock(utc, &zone, false), ("9:41".to_owned(), "Tue Jan 9".to_owned()));
        assert_eq!(clock(utc + 12 * 3600, &zone, false).0, "9:41");
        assert_eq!(clock(utc + 12 * 3600, &zone, true).0, "21:41");
        assert_eq!(iso_date("2024-01-09T10:41:00+01:00"), Some(utc));
        assert_eq!(iso_date("9:41"), None);
    }
}
