//! Simulated location, like the reference simulator's Features → Location
//! menu and Xcode's GPX scenarios.
//!
//! A [`Scenario`] is where the simulated device is: nowhere (`none`), at a
//! fixed coordinate (`lat,lon[,altitude[,accuracy]]`), on one of the built-in
//! routes (`apple`, `city-run`, `city-bicycle-ride`, `freeway-drive`), or on a
//! GPX file's waypoints, track points, or route points. Routes play back on
//! the guest clock: GPX points with times at their recorded pace, other routes
//! at their speed. `YCODE_LOCATION` (or `simulate --location`) chooses the
//! scenario at launch, `YCODE_LOCATION_AFTER_FIRST_FRAME` changes it while the
//! app runs, and the preview's Location control changes it interactively.
//!
//! [`Locations`] keeps each `CLLocationManager`'s update state and decides
//! when to send `locationManager:didUpdateLocations:` or
//! `locationManager:didFailWithError:`; [`crate::simulator_services`] turns
//! those decisions into delegate calls.
//!
//! The built-in routes are Ycode's own approximations of public places in
//! Cupertino and San Francisco, not Apple's data.

use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::Mutex,
};

/// The Unix time at which the guest clock starts.
pub const CLOCK_START_UNIX: f64 = 1_760_000_000.0;
/// Seconds between 1970 and 2001, the reference date of `NSDate`.
pub const REFERENCE_DATE_UNIX: f64 = 978_307_200.0;

/// `kCLErrorLocationUnknown` and `kCLErrorDenied`.
pub const ERROR_LOCATION_UNKNOWN: i64 = 0;
pub const ERROR_DENIED: i64 = 1;

/// How often a moving scenario reports a new position, as Core Location does
/// for GPS-quality updates.
const UPDATE_INTERVAL_NS: u64 = 1_000_000_000;
/// The distance a significant-change monitor waits for.
const SIGNIFICANT_DISTANCE: f64 = 500.0;
const EARTH_RADIUS: f64 = 6_371_008.8;
/// The speed of GPX points without times, in meters per second.
const DEFAULT_GPX_SPEED: f64 = 5.0;

/// Core Location's accuracy constants, exported as `double` data.
pub const DOUBLE_GLOBALS: &[(&str, f64)] = &[
    ("_kCLLocationAccuracyBestForNavigation", -2.0),
    ("_kCLLocationAccuracyBest", -1.0),
    ("_kCLLocationAccuracyNearestTenMeters", 10.0),
    ("_kCLLocationAccuracyHundredMeters", 100.0),
    ("_kCLLocationAccuracyKilometer", 1000.0),
    ("_kCLLocationAccuracyThreeKilometers", 3000.0),
    ("_kCLLocationAccuracyReduced", 3000.0),
    ("_kCLDistanceFilterNone", -1.0),
    ("_CLLocationDistanceMax", f64::MAX),
    ("_CLTimeIntervalMax", f64::MAX),
];

/// One reported position, without its timestamp.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fix {
    pub latitude: f64,
    pub longitude: f64,
    pub altitude: f64,
    pub horizontal_accuracy: f64,
    /// Negative when the altitude is unknown.
    pub vertical_accuracy: f64,
    /// Meters per second; negative when unknown.
    pub speed: f64,
    /// Degrees clockwise from true north; negative when unknown.
    pub course: f64,
}

/// `[[CLLocation alloc] init]`: 0, 0 with no altitude, speed, or course.
impl Default for Fix {
    fn default() -> Self {
        Self {
            horizontal_accuracy: 0.0,
            ..Self::at(0.0, 0.0)
        }
    }
}

impl Fix {
    fn at(latitude: f64, longitude: f64) -> Self {
        Self {
            latitude,
            longitude,
            altitude: 0.0,
            horizontal_accuracy: 5.0,
            vertical_accuracy: -1.0,
            speed: -1.0,
            course: -1.0,
        }
    }
}

/// A point of a route, `time` seconds after its start.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoutePoint {
    pub time: f64,
    pub latitude: f64,
    pub longitude: f64,
    pub altitude: Option<f64>,
}

/// Where the simulated device is.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Scenario {
    /// Location services find no position (Features → Location → None).
    #[default]
    None,
    Fixed {
        name: String,
        fix: Fix,
    },
    Route {
        name: String,
        points: Vec<RoutePoint>,
        /// Starts over at the end, as the reference simulator's built-in
        /// routes do. A GPX file stops at its last point.
        looped: bool,
    },
}

/// The built-in scenarios: their names, labels, and descriptions.
pub const PRESETS: &[(&str, &str)] = &[
    ("apple", "Apple"),
    ("city-run", "City Run"),
    ("city-bicycle-ride", "City Bicycle Ride"),
    ("freeway-drive", "Freeway Drive"),
];

/// Apple Park in Cupertino.
const APPLE_PARK: (f64, f64) = (37.334_900, -122.009_020);

/// A loop of city blocks around Union Square in San Francisco.
const CITY_RUN: &[(f64, f64)] = &[
    (37.787_900, -122.407_400),
    (37.788_300, -122.404_250),
    (37.790_200, -122.404_550),
    (37.789_850, -122.407_700),
];

/// Along the Embarcadero from the Ferry Building to Pier 39 and back.
const CITY_BICYCLE_RIDE: &[(f64, f64)] = &[
    (37.795_500, -122.393_700),
    (37.799_600, -122.397_600),
    (37.803_200, -122.401_800),
    (37.806_400, -122.405_500),
    (37.808_700, -122.409_800),
    (37.806_400, -122.405_500),
    (37.803_200, -122.401_800),
    (37.799_600, -122.397_600),
];

/// Interstate 280 through Cupertino toward San Jose and back.
const FREEWAY_DRIVE: &[(f64, f64)] = &[
    (37.323_300, -122.059_500),
    (37.323_400, -122.032_000),
    (37.323_900, -122.014_500),
    (37.324_800, -121.997_000),
    (37.322_500, -121.976_000),
    (37.319_500, -121.952_000),
    (37.322_500, -121.976_000),
    (37.324_800, -121.997_000),
    (37.323_900, -122.014_500),
    (37.323_400, -122.032_000),
];

/// A closed route through `waypoints` at `speed` meters per second.
fn looped_route(name: &str, waypoints: &[(f64, f64)], speed: f64) -> Scenario {
    let mut points = Vec::with_capacity(waypoints.len() + 1);
    let mut time = 0.0;
    let mut previous: Option<(f64, f64)> = None;
    for &(latitude, longitude) in waypoints.iter().chain(waypoints.first()) {
        if let Some((lat, lon)) = previous {
            time += distance(lat, lon, latitude, longitude) / speed;
        }
        points.push(RoutePoint {
            time,
            latitude,
            longitude,
            altitude: None,
        });
        previous = Some((latitude, longitude));
    }
    Scenario::Route {
        name: name.to_owned(),
        points,
        looped: true,
    }
}

impl Scenario {
    /// Parses `none`, `lat,lon[,altitude[,accuracy]]`, a preset name, or a
    /// GPX file path, optionally followed by `@<meters per second>` to play
    /// it at that speed instead of its recorded times.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let spec = spec.trim();
        let lower = spec.to_ascii_lowercase();
        match lower.replace(['_', ' '], "-").as_str() {
            "" | "none" | "off" => return Ok(Self::None),
            "apple" | "apple-park" => {
                return Ok(Self::Fixed {
                    name: "Apple".into(),
                    fix: Fix::at(APPLE_PARK.0, APPLE_PARK.1),
                });
            }
            "city-run" => return Ok(looped_route("City Run", CITY_RUN, 3.0)),
            "city-bicycle-ride" | "bicycle" => {
                return Ok(looped_route("City Bicycle Ride", CITY_BICYCLE_RIDE, 6.0));
            }
            "freeway-drive" | "freeway" => {
                return Ok(looped_route("Freeway Drive", FREEWAY_DRIVE, 29.0));
            }
            _ => {}
        }
        let (path, speed) = match spec.rsplit_once('@') {
            Some((path, speed)) if speed.trim().parse::<f64>().is_ok() => {
                let speed: f64 = speed.trim().parse().unwrap_or_default();
                if !(speed > 0.0 && speed.is_finite()) {
                    return Err(format!("{spec}: the speed must be positive."));
                }
                (path, Some(speed))
            }
            _ => (spec, None),
        };
        if path.to_ascii_lowercase().ends_with(".gpx") || Path::new(path).is_file() {
            let text = std::fs::read_to_string(path)
                .map_err(|error| format!("Could not read {path}: {error}"))?;
            return parse_gpx(&text, speed).map_err(|error| format!("{path}: {error}"));
        }
        let numbers: Vec<f64> = spec
            .split(',')
            .map(|part| part.trim().parse::<f64>())
            .collect::<Result<_, _>>()
            .map_err(|_| {
                format!(
                    "unknown location {spec:?}: use none, latitude,longitude[,altitude[,accuracy]], {}, or a .gpx file",
                    PRESETS
                        .iter()
                        .map(|(name, _)| *name)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
        let [latitude, longitude, rest @ ..] = numbers.as_slice() else {
            return Err(format!("{spec}: a location needs a latitude and a longitude."));
        };
        if rest.len() > 2 {
            return Err(format!(
                "{spec}: use latitude,longitude[,altitude[,accuracy]]."
            ));
        }
        if !coordinate_is_valid(*latitude, *longitude) {
            return Err(format!("{spec}: the coordinate is out of range."));
        }
        let mut fix = Fix::at(*latitude, *longitude);
        if let Some(&altitude) = rest.first() {
            fix.altitude = altitude;
            fix.vertical_accuracy = 3.0;
        }
        if let Some(&accuracy) = rest.get(1) {
            if accuracy.is_nan() || accuracy <= 0.0 {
                return Err(format!("{spec}: the accuracy must be positive."));
            }
            fix.horizontal_accuracy = accuracy;
        }
        Ok(Self::Fixed {
            name: format!("{latitude}, {longitude}"),
            fix,
        })
    }

    /// A short description for the log and the preview.
    pub fn label(&self) -> String {
        match self {
            Self::None => "None".into(),
            Self::Fixed { name, .. } => name.clone(),
            Self::Route { name, points, .. } => format!("{name} ({} points)", points.len()),
        }
    }

    /// Whether the position changes with time.
    pub fn is_moving(&self, elapsed: f64) -> bool {
        match self {
            Self::Route { points, looped, .. } => {
                *looped || points.last().is_some_and(|last| elapsed < last.time)
            }
            _ => false,
        }
    }

    /// The position `elapsed` seconds after the scenario started.
    pub fn fix_at(&self, elapsed: f64) -> Option<Fix> {
        match self {
            Self::None => None,
            Self::Fixed { fix, .. } => Some(*fix),
            Self::Route { points, looped, .. } => route_fix(points, *looped, elapsed.max(0.0)),
        }
    }
}

fn route_fix(points: &[RoutePoint], looped: bool, elapsed: f64) -> Option<Fix> {
    let first = points.first()?;
    let last = points.last()?;
    let total = last.time - first.time;
    let mut time = first.time + elapsed;
    if looped && total > 0.0 {
        time = first.time + elapsed % total;
    }
    let with_altitude = |fix: &mut Fix, altitude: Option<f64>| {
        if let Some(altitude) = altitude {
            fix.altitude = altitude;
            fix.vertical_accuracy = 3.0;
        }
    };
    let index = points.windows(2).position(|pair| time < pair[1].time);
    let Some(index) = index else {
        // The route has ended: stay at its last point.
        let mut fix = Fix::at(last.latitude, last.longitude);
        with_altitude(&mut fix, last.altitude);
        fix.speed = 0.0;
        if let [.., before, end] = points {
            fix.course = bearing(before.latitude, before.longitude, end.latitude, end.longitude);
        }
        return Some(fix);
    };
    let (from, to) = (points[index], points[index + 1]);
    let span = to.time - from.time;
    let t = if span > 0.0 {
        ((time - from.time) / span).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut fix = Fix::at(
        from.latitude + (to.latitude - from.latitude) * t,
        from.longitude + (to.longitude - from.longitude) * t,
    );
    let altitude = match (from.altitude, to.altitude) {
        (Some(a), Some(b)) => Some(a + (b - a) * t),
        (a, b) => a.or(b),
    };
    with_altitude(&mut fix, altitude);
    let length = distance(from.latitude, from.longitude, to.latitude, to.longitude);
    fix.speed = if span > 0.0 { length / span } else { 0.0 };
    fix.course = if length > 0.0 {
        bearing(from.latitude, from.longitude, to.latitude, to.longitude)
    } else {
        -1.0
    };
    Some(fix)
}

/// The great-circle distance in meters.
pub fn distance(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (phi1, phi2) = (lat1.to_radians(), lat2.to_radians());
    let dphi = (lat2 - lat1).to_radians();
    let dlambda = (lon2 - lon1).to_radians();
    let a = (dphi / 2.0).sin().powi(2) + phi1.cos() * phi2.cos() * (dlambda / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS * a.sqrt().min(1.0).asin()
}

/// The initial bearing in degrees clockwise from north.
fn bearing(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let (phi1, phi2) = (lat1.to_radians(), lat2.to_radians());
    let dlambda = (lon2 - lon1).to_radians();
    let y = dlambda.sin() * phi2.cos();
    let x = phi1.cos() * phi2.sin() - phi1.sin() * phi2.cos() * dlambda.cos();
    (y.atan2(x).to_degrees() + 360.0) % 360.0
}

/// `CLLocationCoordinate2DIsValid`.
pub fn coordinate_is_valid(latitude: f64, longitude: f64) -> bool {
    (-90.0..=90.0).contains(&latitude) && (-180.0..=180.0).contains(&longitude)
}

/// Reads a GPX file's track points, route points, or waypoints, in that order
/// of preference. Points with `<time>` play at their recorded pace unless
/// `speed` is given; points without times move at `speed` or 5 m/s.
pub fn parse_gpx(text: &str, speed: Option<f64>) -> Result<Scenario, String> {
    let mut found = Vec::new();
    for tag in ["trkpt", "rtept", "wpt"] {
        found = gpx_points(text, tag)?;
        if !found.is_empty() {
            break;
        }
    }
    if found.is_empty() {
        return Err("the GPX file has no wpt, trkpt, or rtept points".into());
    }
    let name = gpx_text(text, "name").unwrap_or_else(|| "GPX".into());
    let timed = speed.is_none() && found.iter().all(|(_, time)| time.is_some());
    let start = found[0].1.unwrap_or_default();
    let mut points = Vec::with_capacity(found.len());
    for (index, (point, time)) in found.iter().enumerate() {
        let time = if timed {
            time.unwrap_or_default() - start
        } else if let Some(previous) = points.last() {
            let previous: &RoutePoint = previous;
            previous.time
                + distance(
                    previous.latitude,
                    previous.longitude,
                    point.latitude,
                    point.longitude,
                ) / speed.unwrap_or(DEFAULT_GPX_SPEED)
        } else {
            0.0
        };
        if index > 0 && time < points.last().map_or(0.0, |last: &RoutePoint| last.time) {
            return Err("the GPX point times go backward".into());
        }
        points.push(RoutePoint { time, ..*point });
    }
    if points.len() == 1 {
        let point = points[0];
        let mut fix = Fix::at(point.latitude, point.longitude);
        if let Some(altitude) = point.altitude {
            fix.altitude = altitude;
            fix.vertical_accuracy = 3.0;
        }
        return Ok(Scenario::Fixed { name, fix });
    }
    Ok(Scenario::Route {
        name,
        points,
        looped: false,
    })
}

/// The `<tag lat=".." lon="..">` elements, with their elevation and time.
fn gpx_points(text: &str, tag: &str) -> Result<Vec<(RoutePoint, Option<f64>)>, String> {
    let mut points = Vec::new();
    let open = format!("<{tag}");
    let mut rest = text;
    while let Some(start) = rest.find(&open) {
        rest = &rest[start + open.len()..];
        if !rest.starts_with(|c: char| c.is_whitespace() || c == '>' || c == '/') {
            continue;
        }
        let head_end = rest.find('>').ok_or("an unterminated GPX element")?;
        let head = &rest[..head_end];
        let latitude = attribute(head, "lat").ok_or_else(|| format!("a {tag} without lat"))?;
        let longitude = attribute(head, "lon").ok_or_else(|| format!("a {tag} without lon"))?;
        if !coordinate_is_valid(latitude, longitude) {
            return Err(format!("a {tag} is out of range"));
        }
        let body = if head.ends_with('/') {
            ""
        } else {
            let close = format!("</{tag}>");
            let end = rest.find(&close).unwrap_or(rest.len());
            &rest[head_end + 1..end]
        };
        let altitude = gpx_text(body, "ele").and_then(|value| value.parse().ok());
        let time = match gpx_text(body, "time") {
            Some(value) => {
                Some(parse_time(&value).ok_or_else(|| format!("an unreadable time {value:?}"))?)
            }
            None => None,
        };
        points.push((
            RoutePoint {
                time: 0.0,
                latitude,
                longitude,
                altitude,
            },
            time,
        ));
    }
    Ok(points)
}

fn attribute(head: &str, name: &str) -> Option<f64> {
    let mut rest = head;
    while let Some(index) = rest.find(name) {
        let before = rest[..index].chars().last();
        let after = rest[index + name.len()..].trim_start();
        rest = &rest[index + name.len()..];
        if before.is_some_and(|c| !c.is_whitespace()) {
            continue;
        }
        let Some(value) = after.strip_prefix('=') else {
            continue;
        };
        let value = value.trim_start();
        let quote = value.chars().next()?;
        let value = &value[1..];
        return value[..value.find(quote)?].trim().parse().ok();
    }
    None
}

fn gpx_text(body: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let start = body.find(&open)? + open.len();
    let end = body[start..].find(&format!("</{tag}>"))? + start;
    Some(body[start..end].trim().to_owned())
}

/// Parses an ISO 8601 date and time such as `2025-10-09T08:53:20.5Z` or
/// `2025-10-09T10:53:20+02:00` into Unix seconds.
pub fn parse_time(text: &str) -> Option<f64> {
    let text = text.trim();
    let (date, time) = text.split_once(['T', ' '])?;
    let mut fields = date.splitn(3, '-');
    let year: i64 = fields.next()?.parse().ok()?;
    let month: i64 = fields.next()?.parse().ok()?;
    let day: i64 = fields.next()?.parse().ok()?;
    let (clock, offset) = if let Some(clock) = time.strip_suffix(['Z', 'z']) {
        (clock, 0.0)
    } else if let Some(index) = time.rfind(['+', '-']) {
        let (clock, zone) = time.split_at(index);
        let sign = if zone.starts_with('-') { -1.0 } else { 1.0 };
        let zone = &zone[1..];
        let (hours, minutes) = zone.split_once(':').unwrap_or((zone.get(..2)?, zone.get(2..).unwrap_or("0")));
        let minutes: f64 = if minutes.is_empty() { 0.0 } else { minutes.parse().ok()? };
        (clock, sign * (hours.parse::<f64>().ok()? * 3600.0 + minutes * 60.0))
    } else {
        (time, 0.0)
    };
    let mut parts = clock.splitn(3, ':');
    let hour: f64 = parts.next()?.parse().ok()?;
    let minute: f64 = parts.next()?.parse().ok()?;
    let second: f64 = parts.next().unwrap_or("0").parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Days from the civil calendar (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days as f64 * 86_400.0 + hour * 3600.0 + minute * 60.0 + second - offset)
}

/// Scripted changes: `[<seconds>s:]<scenario>` steps separated by `;`, each
/// that many seconds after the first frame (immediately without a delay).
pub fn parse_script(spec: &str) -> Result<Vec<(f64, Scenario)>, String> {
    spec.split(';')
        .filter(|step| !step.trim().is_empty())
        .map(|step| {
            let step = step.trim();
            let (delay, scenario) = match step.split_once("s:") {
                Some((delay, rest)) if delay.trim().parse::<f64>().is_ok() => {
                    (delay.trim().parse::<f64>().unwrap_or_default(), rest)
                }
                _ => (0.0, step),
            };
            if !(delay >= 0.0 && delay.is_finite()) {
                return Err(format!("{step}: the delay must not be negative."));
            }
            Ok((delay, Scenario::parse(scenario)?))
        })
        .collect()
}

/// The scenario at launch from `YCODE_LOCATION` or the command line, and the
/// scripted changes in `YCODE_LOCATION_AFTER_FIRST_FRAME`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocationScript {
    pub initial: Option<Scenario>,
    pub changes: Vec<(f64, Scenario)>,
}

impl LocationScript {
    pub fn new(command_line: Option<&str>) -> Result<Self, String> {
        let env = std::env::var("YCODE_LOCATION").ok();
        let initial = match command_line.or(env.as_deref()) {
            Some(spec) => Some(
                Scenario::parse(spec).map_err(|error| format!("Simulated location: {error}"))?,
            ),
            None => None,
        };
        let changes = match std::env::var("YCODE_LOCATION_AFTER_FIRST_FRAME") {
            Ok(spec) => parse_script(&spec)
                .map_err(|error| format!("YCODE_LOCATION_AFTER_FIRST_FRAME: {error}"))?,
            Err(_) => Vec::new(),
        };
        Ok(Self { initial, changes })
    }
}

/// The scenario the preview chose, which outlives restarts of the app.
static PREVIEW_SCENARIO: Mutex<Option<Scenario>> = Mutex::new(None);

/// Remembers the preview's choice for the next launch.
pub fn set_preview_scenario(scenario: Scenario) {
    if let Ok(mut current) = PREVIEW_SCENARIO.lock() {
        *current = Some(scenario);
    }
}

pub fn preview_scenario() -> Option<Scenario> {
    PREVIEW_SCENARIO.lock().ok().and_then(|current| current.clone())
}

/// A manager's update settings and progress.
#[derive(Clone, Debug, PartialEq)]
pub struct Manager {
    pub updating: bool,
    pub significant: bool,
    /// A pending `requestLocation`.
    pub one_shot: bool,
    pub desired_accuracy: f64,
    pub distance_filter: f64,
    pub background: bool,
    pub pauses: bool,
    pub activity_type: u64,
    /// The last delivered coordinate.
    last: Option<(f64, f64)>,
    next_at: u64,
    /// Whether the manager already heard that there is no position, or that
    /// it may not have one.
    told_unknown: bool,
    told_denied: bool,
}

impl Default for Manager {
    fn default() -> Self {
        Self {
            updating: false,
            significant: false,
            one_shot: false,
            desired_accuracy: -1.0,
            distance_filter: -1.0,
            background: false,
            pauses: true,
            activity_type: 1,
            last: None,
            next_at: 0,
            told_unknown: false,
            told_denied: false,
        }
    }
}

impl Manager {
    fn active(&self) -> bool {
        self.updating || self.significant || self.one_shot
    }

    fn filter(&self) -> f64 {
        let filter = self.distance_filter.max(0.0);
        if self.significant && !self.updating && !self.one_shot {
            filter.max(SIGNIFICANT_DISTANCE)
        } else {
            filter
        }
    }
}

/// What a manager's delegate hears.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Update { manager: u64, fix: Fix },
    Fail { manager: u64, code: i64 },
}

/// Whether the app may use location: not asked yet, denied, or allowed.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Authorization {
    NotDetermined,
    Denied,
    Allowed,
}

/// The simulated location and the managers that follow it.
#[derive(Debug, Default)]
pub struct Locations {
    scenario: Scenario,
    /// When the scenario started, in guest nanoseconds.
    since: u64,
    managers: BTreeMap<u64, Manager>,
    changes: VecDeque<(f64, Scenario)>,
    first_frame_at: Option<u64>,
}

impl Locations {
    pub fn new(script: &LocationScript, preview: bool) -> Self {
        let scenario = preview
            .then(preview_scenario)
            .flatten()
            .or_else(|| script.initial.clone())
            .unwrap_or_default();
        if scenario != Scenario::None {
            eprintln!("Simulated location: {}", scenario.label());
        }
        Self {
            scenario,
            changes: script.changes.iter().cloned().collect(),
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub fn scenario(&self) -> &Scenario {
        &self.scenario
    }

    /// Moves the device to `scenario` at `now`.
    pub fn set(&mut self, scenario: Scenario, now: u64) {
        eprintln!("Simulated location changed: {}", scenario.label());
        self.scenario = scenario;
        self.since = now;
        for manager in self.managers.values_mut() {
            manager.next_at = now;
            manager.told_unknown = false;
        }
    }

    pub fn manager(&mut self, address: u64) -> &mut Manager {
        self.managers.entry(address).or_default()
    }

    #[cfg(test)]
    pub fn get(&self, address: u64) -> Option<&Manager> {
        self.managers.get(&address)
    }

    /// Starts updates, or a single request, at `now`.
    pub fn start(&mut self, address: u64, now: u64, one_shot: bool, significant: bool) {
        let manager = self.manager(address);
        if one_shot {
            manager.one_shot = true;
        } else if significant {
            manager.significant = true;
        } else {
            manager.updating = true;
        }
        manager.last = None;
        manager.next_at = now;
        manager.told_unknown = false;
        manager.told_denied = false;
    }

    pub fn stop(&mut self, address: u64, significant: bool) {
        if let Some(manager) = self.managers.get_mut(&address) {
            if significant {
                manager.significant = false;
            } else {
                manager.updating = false;
            }
        }
    }

    /// The current position, for `CLLocationManager.location`.
    pub fn current(&self, now: u64) -> Option<Fix> {
        self.scenario.fix_at(self.elapsed(now))
    }

    fn elapsed(&self, now: u64) -> f64 {
        now.saturating_sub(self.since) as f64 / 1e9
    }

    /// Applies scripted changes once the app has drawn its first frame.
    fn apply_script(&mut self, now: u64, first_frame: bool) {
        if first_frame && self.first_frame_at.is_none() {
            self.first_frame_at = Some(now);
        }
        let Some(start) = self.first_frame_at else {
            return;
        };
        while let Some((delay, _)) = self.changes.front()
            && start.saturating_add((delay * 1e9) as u64) <= now
        {
            if let Some((_, scenario)) = self.changes.pop_front() {
                self.set(scenario, now);
            }
        }
    }

    /// The events due at `now`, updating each manager's progress.
    pub fn poll(&mut self, now: u64, first_frame: bool, access: Authorization) -> Vec<Event> {
        self.apply_script(now, first_frame);
        let fix = self.current(now);
        let mut events = Vec::new();
        for (&address, manager) in &mut self.managers {
            if !manager.active() {
                continue;
            }
            match access {
                Authorization::NotDetermined => continue,
                Authorization::Denied => {
                    if !manager.told_denied {
                        manager.told_denied = true;
                        manager.one_shot = false;
                        events.push(Event::Fail {
                            manager: address,
                            code: ERROR_DENIED,
                        });
                    }
                    continue;
                }
                Authorization::Allowed => manager.told_denied = false,
            }
            let Some(mut fix) = fix else {
                if !manager.told_unknown {
                    manager.told_unknown = true;
                    manager.one_shot = false;
                    events.push(Event::Fail {
                        manager: address,
                        code: ERROR_LOCATION_UNKNOWN,
                    });
                }
                continue;
            };
            if manager.next_at > now {
                continue;
            }
            manager.next_at = now.saturating_add(UPDATE_INTERVAL_NS);
            if !manager.reports(&fix) {
                continue;
            }
            // Coarser desired accuracies report coarser positions.
            if manager.desired_accuracy > fix.horizontal_accuracy {
                fix.horizontal_accuracy = manager.desired_accuracy;
            }
            manager.last = Some((fix.latitude, fix.longitude));
            manager.one_shot = false;
            events.push(Event::Update {
                manager: address,
                fix,
            });
        }
        events
    }

    /// Whether [`Self::poll`] would report anything at `now`.
    pub fn has_work(&self, now: u64, first_frame: bool, access: Authorization) -> bool {
        if first_frame && self.first_frame_at.is_none() && !self.changes.is_empty() {
            return true;
        }
        if let (Some(start), Some((delay, _))) = (self.first_frame_at, self.changes.front())
            && start.saturating_add((delay * 1e9) as u64) <= now
        {
            return true;
        }
        let fix = self.current(now);
        self.managers.values().any(|manager| {
            manager.active()
                && match access {
                    Authorization::NotDetermined => false,
                    Authorization::Denied => !manager.told_denied,
                    Authorization::Allowed => match fix {
                        None => !manager.told_unknown,
                        Some(fix) => manager.next_at <= now && manager.reports(&fix),
                    },
                }
        })
    }

    /// When a moving scenario next reports a position to a manager, or a
    /// scripted change is due. Only times at which [`Self::has_work`] holds
    /// count, so that the scheduler never wakes for nothing.
    pub fn next_deadline(&self, now: u64, access: Authorization) -> Option<u64> {
        let scripted = self
            .first_frame_at
            .zip(self.changes.front())
            .map(|(start, (delay, _))| start.saturating_add((delay * 1e9) as u64));
        let moving = access == Authorization::Allowed && self.scenario.is_moving(self.elapsed(now));
        let updates = moving
            .then(|| {
                self.managers
                    .values()
                    .filter(|manager| manager.active())
                    .filter_map(|manager| {
                        let mut at = manager.next_at.max(now.saturating_add(1));
                        // Look an hour ahead for a position past the filter.
                        for _ in 0..3600 {
                            let fix = self.current(at)?;
                            if manager.reports(&fix) {
                                return Some(at);
                            }
                            at = at.saturating_add(UPDATE_INTERVAL_NS);
                        }
                        None
                    })
                    .min()
            })
            .flatten();
        scripted.into_iter().chain(updates).min()
    }
}

impl Manager {
    /// Whether the manager hears about `fix`: the first position, a single
    /// request, or a move past the distance filter.
    fn reports(&self, fix: &Fix) -> bool {
        match self.last {
            None => true,
            Some(_) if self.one_shot => true,
            Some((latitude, longitude)) => {
                let meters = distance(latitude, longitude, fix.latitude, fix.longitude);
                meters > 0.0 && meters >= self.filter()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = 1_000_000_000;

    #[test]
    fn parses_coordinates_presets_and_none() {
        assert_eq!(Scenario::parse("none").unwrap(), Scenario::None);
        let Scenario::Fixed { fix, .. } = Scenario::parse("51.5007, -0.1246, 12, 8").unwrap() else {
            panic!("expected a fixed location");
        };
        assert_eq!((fix.latitude, fix.longitude), (51.5007, -0.1246));
        assert_eq!((fix.altitude, fix.vertical_accuracy, fix.horizontal_accuracy), (12.0, 3.0, 8.0));
        let Scenario::Fixed { fix, .. } = Scenario::parse("Apple").unwrap() else {
            panic!("expected Apple Park");
        };
        assert_eq!(fix.vertical_accuracy, -1.0);
        for (name, _) in PRESETS {
            assert!(Scenario::parse(name).is_ok(), "{name}");
        }
        assert!(Scenario::parse("91,0").is_err());
        assert!(Scenario::parse("somewhere").is_err());
        assert!(Scenario::parse("1,2,3,4,5").is_err());
    }

    #[test]
    fn routes_move_at_their_speed_and_loop() {
        let route = Scenario::parse("city-run").unwrap();
        let a = route.fix_at(0.0).unwrap();
        let b = route.fix_at(10.0).unwrap();
        let moved = distance(a.latitude, a.longitude, b.latitude, b.longitude);
        assert!((moved - 30.0).abs() < 0.5, "{moved}");
        assert!((b.speed - 3.0).abs() < 1e-6);
        assert!((0.0..360.0).contains(&b.course));
        let Scenario::Route { points, .. } = &route else {
            panic!("expected a route");
        };
        let lap = points.last().unwrap().time;
        let again = route.fix_at(lap + 10.0).unwrap();
        assert!((again.latitude - b.latitude).abs() < 1e-9);
        assert!(route.is_moving(lap * 5.0));
        let freeway = Scenario::parse("freeway-drive").unwrap().fix_at(30.0).unwrap();
        assert!((freeway.speed - 29.0).abs() < 1e-6);
    }

    #[test]
    fn reads_gpx_times_elevation_and_speed() {
        let gpx = r#"<?xml version="1.0"?>
<gpx version="1.1" creator="test"><trk><name>Walk</name><trkseg>
  <trkpt lat="10.0" lon="20.0"><ele>100</ele><time>2025-10-09T08:53:20Z</time></trkpt>
  <trkpt lon="20.001" lat="10.0"><ele>110</ele><time>2025-10-09T10:53:30+02:00</time></trkpt>
  <trkpt lat='10.001' lon='20.001'><ele>120</ele><time>2025-10-09T08:53:40.000Z</time></trkpt>
</trkseg></trk></gpx>"#;
        let scenario = parse_gpx(gpx, None).unwrap();
        let Scenario::Route { name, points, looped } = &scenario else {
            panic!("expected a route");
        };
        assert_eq!(name, "Walk");
        assert!(!looped);
        assert_eq!(points.iter().map(|p| p.time).collect::<Vec<_>>(), [0.0, 10.0, 20.0]);
        let middle = scenario.fix_at(5.0).unwrap();
        assert!((middle.longitude - 20.0005).abs() < 1e-9);
        assert!((middle.altitude - 105.0).abs() < 1e-9);
        assert!(middle.speed > 10.0 && middle.speed < 11.5, "{}", middle.speed);
        assert!((middle.course - 90.0).abs() < 0.1);
        let end = scenario.fix_at(60.0).unwrap();
        assert_eq!((end.latitude, end.speed), (10.001, 0.0));
        assert!(!scenario.is_moving(60.0));
        let paced = parse_gpx(gpx, Some(1.0)).unwrap().fix_at(50.0).unwrap();
        assert!((paced.speed - 1.0).abs() < 1e-6);
        let waypoint = parse_gpx(r#"<gpx><wpt lat="1" lon="2"/></gpx>"#, None).unwrap();
        assert!(matches!(waypoint, Scenario::Fixed { .. }));
        assert!(parse_gpx("<gpx></gpx>", None).is_err());
    }

    #[test]
    fn parses_iso_times() {
        assert_eq!(parse_time("2025-10-09T08:53:20Z"), Some(CLOCK_START_UNIX));
        assert_eq!(parse_time("1970-01-01T00:00:00Z"), Some(0.0));
        assert_eq!(parse_time("2025-10-09T03:53:20.5-05:00"), Some(CLOCK_START_UNIX + 0.5));
        assert_eq!(parse_time("yesterday"), None);
    }

    #[test]
    fn scripts_change_the_location_after_the_first_frame() {
        let steps = parse_script("apple; 3s:city-run;4.5s:none").unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[1].0, 3.0);
        let mut locations = Locations::new(
            &LocationScript {
                initial: None,
                changes: steps,
            },
            false,
        );
        locations.poll(SECOND, true, Authorization::Allowed);
        assert!(matches!(locations.scenario(), Scenario::Fixed { .. }));
        assert_eq!(locations.next_deadline(SECOND, Authorization::Allowed), Some(4 * SECOND));
        locations.poll(4 * SECOND, false, Authorization::Allowed);
        assert!(matches!(locations.scenario(), Scenario::Route { .. }));
        locations.poll(6 * SECOND, false, Authorization::Allowed);
        assert_eq!(locations.scenario(), &Scenario::None);
    }

    #[test]
    fn delivers_updates_failures_and_honors_filters() {
        let mut locations = Locations::default();
        locations.set(Scenario::parse("1,2").unwrap(), 0);
        locations.start(0x10, 0, false, false);
        locations.manager(0x10).desired_accuracy = 1000.0;
        // Nothing before the user answers.
        assert!(!locations.has_work(0, false, Authorization::NotDetermined));
        assert!(locations.poll(0, false, Authorization::NotDetermined).is_empty());
        assert!(locations.has_work(0, false, Authorization::Allowed));
        let events = locations.poll(0, false, Authorization::Allowed);
        let [Event::Update { fix, .. }] = events.as_slice() else {
            panic!("{events:?}");
        };
        assert_eq!(fix.horizontal_accuracy, 1000.0);
        // A fixed location reports once.
        assert!(!locations.has_work(5 * SECOND, false, Authorization::Allowed));
        assert_eq!(locations.next_deadline(5 * SECOND, Authorization::Allowed), None);
        // A single request reports the position again, then ends.
        locations.start(0x20, 5 * SECOND, true, false);
        assert_eq!(locations.poll(5 * SECOND, false, Authorization::Allowed).len(), 1);
        assert!(!locations.get(0x20).unwrap().one_shot);
        // A route with a distance filter.
        locations.set(Scenario::parse("city-run").unwrap(), 6 * SECOND);
        locations.manager(0x10).distance_filter = 10.0;
        let mut updates = 0;
        for second in 6..30 {
            updates += locations.poll(second * SECOND, false, Authorization::Allowed).len();
        }
        // 3 m/s with a 10 m filter: the first fix, then every fourth second.
        assert!((6..=7).contains(&updates), "{updates}");
        // No position, then denial.
        locations.set(Scenario::None, 40 * SECOND);
        let events = locations.poll(40 * SECOND, false, Authorization::Allowed);
        assert_eq!(events, [Event::Fail { manager: 0x10, code: ERROR_LOCATION_UNKNOWN }]);
        assert!(locations.poll(41 * SECOND, false, Authorization::Allowed).is_empty());
        let events = locations.poll(42 * SECOND, false, Authorization::Denied);
        assert_eq!(events, [Event::Fail { manager: 0x10, code: ERROR_DENIED }]);
        assert!(!locations.has_work(43 * SECOND, false, Authorization::Denied));
        locations.stop(0x10, false);
        locations.set(Scenario::parse("apple").unwrap(), 50 * SECOND);
        assert!(!locations.has_work(50 * SECOND, false, Authorization::Allowed));
    }
}
