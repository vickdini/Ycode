//! The simulated device's settings: appearance, Dynamic Type, accessibility
//! display options, languages, region, and time zone.
//!
//! Each setting comes from a `YCODE_*` environment variable, and
//! `YCODE_SETTINGS_AFTER_FIRST_FRAME` or the preview window changes them while
//! the app runs.

/// Dynamic Type sizes: the `YCODE_CONTENT_SIZE` value, a label, the UIKit
/// `UIContentSizeCategory` string, and the body text size in points that
/// Apple's typography guidelines give for it.
pub const CONTENT_SIZES: [(&str, &str, &[u8], f64); 12] = [
    ("xs", "Extra small", b"UICTContentSizeCategoryXS", 14.0),
    ("s", "Small", b"UICTContentSizeCategoryS", 15.0),
    ("m", "Medium", b"UICTContentSizeCategoryM", 16.0),
    ("l", "Large (default)", b"UICTContentSizeCategoryL", 17.0),
    ("xl", "Extra large", b"UICTContentSizeCategoryXL", 19.0),
    (
        "xxl",
        "Extra extra large",
        b"UICTContentSizeCategoryXXL",
        21.0,
    ),
    (
        "xxxl",
        "Extra extra extra large",
        b"UICTContentSizeCategoryXXXL",
        23.0,
    ),
    (
        "ax1",
        "Accessibility medium",
        b"UICTContentSizeCategoryAccessibilityM",
        28.0,
    ),
    (
        "ax2",
        "Accessibility large",
        b"UICTContentSizeCategoryAccessibilityL",
        33.0,
    ),
    (
        "ax3",
        "Accessibility extra large",
        b"UICTContentSizeCategoryAccessibilityXL",
        40.0,
    ),
    (
        "ax4",
        "Accessibility XXL",
        b"UICTContentSizeCategoryAccessibilityXXL",
        47.0,
    ),
    (
        "ax5",
        "Accessibility XXXL",
        b"UICTContentSizeCategoryAccessibilityXXXL",
        53.0,
    ),
];
const DEFAULT_CONTENT_SIZE: usize = 3;

/// Regions whose locales use a 12-hour clock by default, after CLDR.
const TWELVE_HOUR_REGIONS: &[&str] = &[
    "US", "CA", "AU", "NZ", "IN", "PH", "PK", "BD", "EG", "SA", "AE", "JO", "MY", "CO", "MX", "KR",
    "TW",
];

/// IANA time zones and their current POSIX TZ rules, from the tz database.
const TIME_ZONES: &[(&str, &str)] = &[
    ("UTC", "UTC0"),
    ("GMT", "GMT0"),
    ("Europe/London", "GMT0BST,M3.5.0/1,M10.5.0"),
    ("Europe/Dublin", "GMT0IST,M3.5.0/1,M10.5.0"),
    ("Europe/Lisbon", "WET0WEST,M3.5.0/1,M10.5.0"),
    ("Europe/Paris", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Berlin", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Madrid", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Rome", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Amsterdam", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Brussels", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Vienna", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Zurich", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Stockholm", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Oslo", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Copenhagen", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Warsaw", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Prague", "CET-1CEST,M3.5.0,M10.5.0/3"),
    ("Europe/Athens", "EET-2EEST,M3.5.0/3,M10.5.0/4"),
    ("Europe/Helsinki", "EET-2EEST,M3.5.0/3,M10.5.0/4"),
    ("Europe/Kyiv", "EET-2EEST,M3.5.0/3,M10.5.0/4"),
    ("Europe/Bucharest", "EET-2EEST,M3.5.0/3,M10.5.0/4"),
    ("Europe/Istanbul", "<+03>-3"),
    ("Europe/Moscow", "MSK-3"),
    ("America/New_York", "EST5EDT,M3.2.0,M11.1.0"),
    ("America/Toronto", "EST5EDT,M3.2.0,M11.1.0"),
    ("America/Detroit", "EST5EDT,M3.2.0,M11.1.0"),
    ("America/Chicago", "CST6CDT,M3.2.0,M11.1.0"),
    ("America/Denver", "MST7MDT,M3.2.0,M11.1.0"),
    ("America/Phoenix", "MST7"),
    ("America/Los_Angeles", "PST8PDT,M3.2.0,M11.1.0"),
    ("America/Vancouver", "PST8PDT,M3.2.0,M11.1.0"),
    ("America/Anchorage", "AKST9AKDT,M3.2.0,M11.1.0"),
    ("America/Halifax", "AST4ADT,M3.2.0,M11.1.0"),
    ("America/St_Johns", "NST3:30NDT,M3.2.0,M11.1.0"),
    ("America/Mexico_City", "CST6"),
    ("America/Bogota", "<-05>5"),
    ("America/Sao_Paulo", "<-03>3"),
    ("America/Argentina/Buenos_Aires", "<-03>3"),
    ("Pacific/Honolulu", "HST10"),
    ("Pacific/Auckland", "NZST-12NZDT,M9.5.0,M4.1.0/3"),
    ("Australia/Sydney", "AEST-10AEDT,M10.1.0,M4.1.0/3"),
    ("Australia/Melbourne", "AEST-10AEDT,M10.1.0,M4.1.0/3"),
    ("Australia/Brisbane", "AEST-10"),
    ("Australia/Adelaide", "ACST-9:30ACDT,M10.1.0,M4.1.0/3"),
    ("Australia/Perth", "AWST-8"),
    ("Asia/Tokyo", "JST-9"),
    ("Asia/Seoul", "KST-9"),
    ("Asia/Shanghai", "CST-8"),
    ("Asia/Hong_Kong", "HKT-8"),
    ("Asia/Taipei", "CST-8"),
    ("Asia/Singapore", "<+08>-8"),
    ("Asia/Manila", "PST-8"),
    ("Asia/Bangkok", "<+07>-7"),
    ("Asia/Jakarta", "WIB-7"),
    ("Asia/Kolkata", "IST-5:30"),
    ("Asia/Kathmandu", "<+0545>-5:45"),
    ("Asia/Karachi", "PKT-5"),
    ("Asia/Dubai", "<+04>-4"),
    ("Asia/Jerusalem", "IST-2IDT,M3.4.4/26,M10.5.0"),
    ("Africa/Cairo", "EET-2EEST,M4.5.5/0,M10.5.4/24"),
    ("Africa/Johannesburg", "SAST-2"),
    ("Africa/Lagos", "WAT-1"),
    ("Africa/Nairobi", "EAT-3"),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    #[default]
    Light,
    Dark,
}

/// A daylight saving transition: month (1–12), week (1–5, where 5 is the
/// last), weekday (0 is Sunday), and the local time in seconds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Transition {
    month: u32,
    week: u32,
    weekday: u32,
    time: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Daylight {
    abbreviation: String,
    offset: i64,
    start: Transition,
    end: Transition,
}

/// A time zone with a POSIX rule: its standard offset and, optionally, a
/// yearly daylight saving period. Offsets are seconds east of UTC.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeZone {
    name: String,
    abbreviation: String,
    offset: i64,
    daylight: Option<Daylight>,
}

/// The local time zone at one instant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZoneOffset {
    pub seconds_east: i64,
    pub daylight: bool,
    pub abbreviation: String,
}

impl Default for TimeZone {
    fn default() -> Self {
        Self::named("UTC").expect("UTC is a known time zone")
    }
}

impl TimeZone {
    /// An IANA name from the built-in table, or a POSIX TZ rule such as
    /// `CET-1CEST,M3.5.0,M10.5.0/3`.
    pub fn named(name: &str) -> Option<Self> {
        let rule = TIME_ZONES
            .iter()
            .find(|(zone, _)| zone.eq_ignore_ascii_case(name))
            .map(|&(zone, rule)| (zone, rule));
        let (name, rule) = rule.unwrap_or((name, name));
        let mut zone = parse_posix(rule)?;
        zone.name = name.to_owned();
        Some(zone)
    }

    pub fn names() -> impl Iterator<Item = &'static str> {
        TIME_ZONES.iter().map(|(name, _)| *name)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The offset, daylight saving state, and abbreviation at `utc` seconds
    /// since 1970.
    pub fn at(&self, utc: i64) -> ZoneOffset {
        let standard = ZoneOffset {
            seconds_east: self.offset,
            daylight: false,
            abbreviation: self.abbreviation.clone(),
        };
        let Some(daylight) = &self.daylight else {
            return standard;
        };
        let year = civil_from_days((utc + self.offset).div_euclid(86_400)).0;
        // Start times are in standard time and end times in daylight time.
        let start =
            transition_day(year, daylight.start) * 86_400 + daylight.start.time - self.offset;
        let end = transition_day(year, daylight.end) * 86_400 + daylight.end.time - daylight.offset;
        let in_daylight = if start < end {
            (start..end).contains(&utc)
        } else {
            !(end..start).contains(&utc)
        };
        if in_daylight {
            ZoneOffset {
                seconds_east: daylight.offset,
                daylight: true,
                abbreviation: daylight.abbreviation.clone(),
            }
        } else {
            standard
        }
    }
}

fn parse_posix(rule: &str) -> Option<TimeZone> {
    let mut rest = rule.trim();
    let abbreviation = take_abbreviation(&mut rest)?;
    let offset = -take_offset(&mut rest)?;
    if rest.is_empty() {
        return Some(TimeZone {
            name: String::new(),
            abbreviation,
            offset,
            daylight: None,
        });
    }
    let daylight_abbreviation = take_abbreviation(&mut rest)?;
    let daylight_offset = if rest.starts_with(',') {
        offset + 3600
    } else {
        -take_offset(&mut rest)?
    };
    let rest = rest.strip_prefix(',')?;
    let (start, end) = rest.split_once(',')?;
    Some(TimeZone {
        name: String::new(),
        abbreviation,
        offset,
        daylight: Some(Daylight {
            abbreviation: daylight_abbreviation,
            offset: daylight_offset,
            start: parse_transition(start)?,
            end: parse_transition(end)?,
        }),
    })
}

fn take_abbreviation(rest: &mut &str) -> Option<String> {
    let (abbreviation, remainder) = if let Some(quoted) = rest.strip_prefix('<') {
        let (inside, after) = quoted.split_once('>')?;
        (inside, after)
    } else {
        let end = rest
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        rest.split_at(end)
    };
    if abbreviation.len() < 3 {
        return None;
    }
    *rest = remainder;
    Some(abbreviation.to_owned())
}

/// Parses `[+-]hh[:mm[:ss]]` into seconds.
fn take_offset(rest: &mut &str) -> Option<i64> {
    let end = rest
        .find(|c: char| !(c.is_ascii_digit() || matches!(c, ':' | '+' | '-')))
        .unwrap_or(rest.len());
    let (text, remainder) = rest.split_at(end);
    *rest = remainder;
    parse_clock(text)
}

fn parse_clock(text: &str) -> Option<i64> {
    let (sign, digits) = match text.as_bytes().first()? {
        b'-' => (-1, &text[1..]),
        b'+' => (1, &text[1..]),
        _ => (1, text),
    };
    let mut seconds = 0;
    let mut unit = 3600;
    for part in digits.split(':') {
        if part.is_empty() || unit == 0 {
            return None;
        }
        seconds += part.parse::<i64>().ok()? * unit;
        unit /= 60;
    }
    Some(sign * seconds)
}

fn parse_transition(text: &str) -> Option<Transition> {
    let (date, time) = text.split_once('/').unwrap_or((text, "2"));
    let mut fields = date.strip_prefix('M')?.split('.');
    let mut field = || fields.next()?.parse::<u32>().ok();
    let (month, week, weekday) = (field()?, field()?, field()?);
    ((1..=12).contains(&month) && (1..=5).contains(&week) && weekday < 7).then_some(Transition {
        month,
        week,
        weekday,
        time: parse_clock(time)?,
    })
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// days-from-civil algorithm).
pub fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let month = i64::from(month);
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The year, month, and day for days since 1970-01-01.
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

fn transition_day(year: i64, rule: Transition) -> i64 {
    let first = days_from_civil(year, rule.month, 1);
    let first_weekday = (first + 4).rem_euclid(7);
    let mut day = first
        + (i64::from(rule.weekday) - first_weekday).rem_euclid(7)
        + 7 * i64::from(rule.week - 1);
    let next_month = if rule.month == 12 {
        days_from_civil(year + 1, 1, 1)
    } else {
        days_from_civil(year, rule.month + 1, 1)
    };
    while day >= next_month {
        day -= 7;
    }
    day
}

/// Settings the app reads through UIKit and Foundation.
#[derive(Clone, Debug, PartialEq)]
pub struct GuestSettings {
    pub appearance: Appearance,
    /// An index into [`CONTENT_SIZES`].
    pub content_size: usize,
    pub increase_contrast: bool,
    pub bold_text: bool,
    pub reduce_motion: bool,
    /// BCP 47 language tags in order of preference, such as `fr-CA`.
    pub languages: Vec<String>,
    /// The ISO region code, such as `FR`.
    pub region: String,
    pub time_zone: TimeZone,
}

impl Default for GuestSettings {
    fn default() -> Self {
        Self {
            appearance: Appearance::Light,
            content_size: DEFAULT_CONTENT_SIZE,
            increase_contrast: false,
            bold_text: false,
            reduce_motion: false,
            languages: vec!["en-US".to_owned()],
            region: "US".to_owned(),
            time_zone: TimeZone::default(),
        }
    }
}

/// What changed between two settings, to choose the notifications to send.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SettingsChanges {
    pub appearance: bool,
    pub content_size: bool,
    pub contrast: bool,
    pub bold_text: bool,
    pub reduce_motion: bool,
    pub locale: bool,
    pub time_zone: bool,
}

impl SettingsChanges {
    /// Whether the app's trait collection changed.
    pub fn traits(self) -> bool {
        self.appearance || self.content_size || self.contrast || self.bold_text
    }
}

/// The environment variables that set each key, also used as the keys of
/// `YCODE_SETTINGS_AFTER_FIRST_FRAME`.
const KEYS: [(&str, &str); 9] = [
    ("appearance", "YCODE_APPEARANCE"),
    ("content-size", "YCODE_CONTENT_SIZE"),
    ("increase-contrast", "YCODE_INCREASE_CONTRAST"),
    ("bold-text", "YCODE_BOLD_TEXT"),
    ("reduce-motion", "YCODE_REDUCE_MOTION"),
    ("languages", "YCODE_LANGUAGES"),
    ("locale", "YCODE_LOCALE"),
    ("region", "YCODE_REGION"),
    ("time-zone", "YCODE_TIME_ZONE"),
];

impl GuestSettings {
    pub fn from_env() -> Result<Self, String> {
        let mut settings = Self::default();
        let mut pairs = Vec::new();
        for (key, variable) in KEYS {
            if let Some(value) = std::env::var_os(variable) {
                let value = value
                    .into_string()
                    .map_err(|_| format!("{variable} must be valid Unicode."))?;
                pairs.push((key, value));
            }
        }
        settings
            .apply_pairs(pairs.iter().map(|(key, value)| (*key, value.as_str())))
            .map_err(|error| error.replace("$PREFIX", "YCODE_"))?;
        Ok(settings)
    }

    /// Applies `key=value` pairs separated by semicolons, such as
    /// `appearance=dark;content-size=xxl`.
    pub fn apply_spec(&mut self, spec: &str) -> Result<(), String> {
        let pairs = spec
            .split(';')
            .filter(|pair| !pair.trim().is_empty())
            .map(|pair| {
                pair.split_once('=')
                    .map(|(key, value)| (key.trim(), value.trim()))
                    .ok_or_else(|| format!("Settings entry {pair:?} needs a key=value pair."))
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.apply_pairs(pairs.into_iter())
    }

    fn apply_pairs<'a>(
        &mut self,
        pairs: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Result<(), String> {
        let mut languages = None;
        let mut locale = None;
        let mut region = None;
        for (key, value) in pairs {
            let variable = KEYS
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, variable)| *variable)
                .ok_or_else(|| {
                    let names: Vec<_> = KEYS.iter().map(|(name, _)| *name).collect();
                    format!("Unknown setting {key:?}. Use one of: {}.", names.join(", "))
                })?;
            match key {
                "appearance" => {
                    self.appearance = match value.to_ascii_lowercase().as_str() {
                        "light" => Appearance::Light,
                        "dark" => Appearance::Dark,
                        _ => return Err(format!("{variable} must be light or dark.")),
                    }
                }
                "content-size" => {
                    self.content_size = content_size_index(value).ok_or_else(|| {
                        let names: Vec<_> = CONTENT_SIZES.iter().map(|size| size.0).collect();
                        format!("{variable} must be one of: {}.", names.join(", "))
                    })?;
                }
                "increase-contrast" => self.increase_contrast = parse_flag(variable, value)?,
                "bold-text" => self.bold_text = parse_flag(variable, value)?,
                "reduce-motion" => self.reduce_motion = parse_flag(variable, value)?,
                "languages" => {
                    let list: Vec<_> = value
                        .split(',')
                        .map(|tag| tag.trim().replace('_', "-"))
                        .filter(|tag| !tag.is_empty())
                        .collect();
                    if list.is_empty() || list.iter().any(|tag| !valid_tag(tag)) {
                        return Err(format!(
                            "{variable} must list language tags separated by commas, such as fr-FR,en-US."
                        ));
                    }
                    languages = Some(list);
                }
                "locale" => {
                    let (language, country) = value
                        .replace('-', "_")
                        .rsplit_once('_')
                        .map(|(language, country)| (language.to_owned(), country.to_owned()))
                        .filter(|(language, country)| valid_tag(language) && valid_region(country))
                        .ok_or_else(|| {
                            format!("{variable} must be a language and region, such as fr_FR.")
                        })?;
                    locale = Some((language.replace('_', "-"), country.to_ascii_uppercase()));
                }
                "region" => {
                    if !valid_region(value) {
                        return Err(format!("{variable} must be a region code, such as FR."));
                    }
                    region = Some(value.to_ascii_uppercase());
                }
                "time-zone" => {
                    self.time_zone = TimeZone::named(value).ok_or_else(|| {
                        format!(
                            "Unknown {variable} {value:?}. Use an IANA name such as Europe/Paris or a POSIX rule such as CET-1CEST,M3.5.0,M10.5.0/3."
                        )
                    })?;
                }
                _ => unreachable!(),
            }
        }
        // A locale sets the region and, unless languages are given, the
        // preferred language, as choosing a language and region on a device
        // does.
        if let Some((language, country)) = &locale {
            if languages.is_none() {
                languages = Some(vec![format!("{language}-{country}")]);
            }
            self.region = country.clone();
        }
        if let Some(list) = languages {
            if locale.is_none()
                && region.is_none()
                && let Some(country) = list[0].split('-').skip(1).find(|part| valid_region(part))
            {
                self.region = country.to_ascii_uppercase();
            }
            self.languages = list;
        }
        if let Some(region) = region {
            self.region = region;
        }
        Ok(())
    }

    /// `NSLocale.currentLocale`'s identifier: the first preferred language
    /// without its region, then the device's region, such as `fr_CA`.
    pub fn locale_identifier(&self) -> String {
        let language = self.languages.first().map_or("en", String::as_str);
        let base: Vec<_> = language
            .split('-')
            .enumerate()
            .take_while(|(index, part)| *index == 0 || !valid_region(part))
            .map(|(_, part)| part)
            .collect();
        format!("{}_{}", base.join("-"), self.region)
    }

    pub fn content_size_category(&self) -> &'static [u8] {
        CONTENT_SIZES[self.content_size].2
    }

    /// `UITraitCollection.userInterfaceStyle`: light (1) or dark (2).
    pub fn user_interface_style(&self) -> u64 {
        match self.appearance {
            Appearance::Light => 1,
            Appearance::Dark => 2,
        }
    }

    /// Whether the region's clock is 24-hour, which decides the skeleton
    /// `NSDateFormatter` returns for the `j` template.
    pub fn uses_24_hour_clock(&self) -> bool {
        !TWELVE_HOUR_REGIONS.contains(&self.region.as_str())
    }

    pub fn changes_to(&self, next: &Self) -> SettingsChanges {
        SettingsChanges {
            appearance: self.appearance != next.appearance,
            content_size: self.content_size != next.content_size,
            contrast: self.increase_contrast != next.increase_contrast,
            bold_text: self.bold_text != next.bold_text,
            reduce_motion: self.reduce_motion != next.reduce_motion,
            locale: self.languages != next.languages || self.region != next.region,
            time_zone: self.time_zone != next.time_zone,
        }
    }
}

fn content_size_index(value: &str) -> Option<usize> {
    let lower = value.to_ascii_lowercase();
    CONTENT_SIZES
        .iter()
        .position(|(option, label, category, _)| {
            *option == lower
                || label.eq_ignore_ascii_case(value)
                || category.eq_ignore_ascii_case(value.as_bytes())
        })
}

fn parse_flag(variable: &str, value: &str) -> Result<bool, String> {
    match value.to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Ok(true),
        "0" | "false" | "off" | "no" => Ok(false),
        _ => Err(format!("{variable} must be 1 or 0.")),
    }
}

fn valid_tag(tag: &str) -> bool {
    !tag.is_empty()
        && tag.split('-').all(|part| {
            !part.is_empty() && part.len() <= 8 && part.chars().all(|c| c.is_ascii_alphanumeric())
        })
        && tag.split('-').next().is_some_and(|language| {
            (2..=3).contains(&language.len()) && language.chars().all(|c| c.is_ascii_alphabetic())
        })
}

fn valid_region(region: &str) -> bool {
    (region.len() == 2 && region.chars().all(|c| c.is_ascii_alphabetic()))
        || (region.len() == 3 && region.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(year: i64, month: u32, day: u32, hour: i64, minute: i64) -> i64 {
        days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60
    }

    #[test]
    fn converts_civil_dates() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(1_760_000_000 / 86_400), (2025, 10, 9));
        for days in [-800_000, -1, 0, 59, 365, 11_016, 20_000, 1_000_000] {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), days);
        }
    }

    #[test]
    fn applies_daylight_saving_rules() {
        let paris = TimeZone::named("Europe/Paris").unwrap();
        // 2025 runs from 30 March 01:00 UTC to 26 October 01:00 UTC.
        assert_eq!(paris.at(utc(2025, 3, 30, 0, 59)).abbreviation, "CET");
        let summer = paris.at(utc(2025, 3, 30, 1, 0));
        assert_eq!((summer.seconds_east, summer.daylight), (7200, true));
        assert_eq!(summer.abbreviation, "CEST");
        assert_eq!(paris.at(utc(2025, 10, 26, 0, 59)).abbreviation, "CEST");
        assert_eq!(paris.at(utc(2025, 10, 26, 1, 0)).seconds_east, 3600);

        let new_york = TimeZone::named("America/New_York").unwrap();
        // 9 March 2025 07:00 UTC to 2 November 06:00 UTC.
        assert_eq!(new_york.at(utc(2025, 3, 9, 6, 59)).seconds_east, -18_000);
        assert_eq!(new_york.at(utc(2025, 3, 9, 7, 0)).abbreviation, "EDT");
        assert_eq!(new_york.at(utc(2025, 11, 2, 5, 59)).seconds_east, -14_400);
        assert_eq!(new_york.at(utc(2025, 11, 2, 6, 0)).abbreviation, "EST");

        // Southern hemisphere: daylight time spans the new year.
        let sydney = TimeZone::named("Australia/Sydney").unwrap();
        assert_eq!(sydney.at(utc(2025, 1, 15, 0, 0)).abbreviation, "AEDT");
        assert_eq!(sydney.at(utc(2025, 7, 15, 0, 0)).seconds_east, 36_000);
        // 5 October 2025 at 02:00 AEST is 4 October 16:00 UTC.
        assert_eq!(sydney.at(utc(2025, 10, 4, 16, 0)).abbreviation, "AEDT");
        assert_eq!(sydney.at(utc(2025, 10, 4, 15, 59)).abbreviation, "AEST");

        let kolkata = TimeZone::named("asia/kolkata").unwrap();
        assert_eq!(kolkata.name(), "Asia/Kolkata");
        assert_eq!(kolkata.at(0).seconds_east, 19_800);
        assert!(!kolkata.at(utc(2025, 7, 1, 0, 0)).daylight);
        let dubai = TimeZone::named("Asia/Dubai").unwrap();
        assert_eq!(dubai.at(0).abbreviation, "+04");

        let custom = TimeZone::named("XST-3XDT,M3.5.0,M10.5.0/3").unwrap();
        assert_eq!(custom.at(utc(2025, 7, 1, 0, 0)).seconds_east, 4 * 3600);
        assert!(TimeZone::named("Mars/Olympus").is_none());
    }

    #[test]
    fn reads_settings_and_live_changes() {
        let mut settings = GuestSettings::default();
        assert_eq!(settings.locale_identifier(), "en_US");
        assert!(!settings.uses_24_hour_clock());
        assert_eq!(
            settings.content_size_category(),
            b"UICTContentSizeCategoryL"
        );
        let before = settings.clone();
        settings
            .apply_spec("appearance=dark; content-size=xxl; bold-text=1; languages=fr-CA,en-US")
            .unwrap();
        assert_eq!(settings.user_interface_style(), 2);
        assert_eq!(
            settings.content_size_category(),
            b"UICTContentSizeCategoryXXL"
        );
        assert_eq!(settings.locale_identifier(), "fr_CA");
        assert!(settings.uses_24_hour_clock() == !TWELVE_HOUR_REGIONS.contains(&"CA"));
        let changes = before.changes_to(&settings);
        assert!(changes.appearance && changes.content_size && changes.bold_text && changes.locale);
        assert!(!changes.time_zone && !changes.reduce_motion && !changes.contrast);

        settings
            .apply_spec("locale=de_AT;time-zone=Europe/Vienna")
            .unwrap();
        assert_eq!(settings.languages, ["de-AT"]);
        assert_eq!(settings.locale_identifier(), "de_AT");
        assert!(settings.uses_24_hour_clock());
        settings
            .apply_spec("languages=zh-Hans-CN,en;region=SG")
            .unwrap();
        assert_eq!(settings.locale_identifier(), "zh-Hans_SG");
        settings
            .apply_spec("content-size=UICTContentSizeCategoryAccessibilityXXXL")
            .unwrap();
        assert_eq!(settings.content_size, 11);

        assert!(settings.apply_spec("appearance=sepia").is_err());
        assert!(settings.apply_spec("time-zone=Nowhere").is_err());
        assert!(settings.apply_spec("volume=11").is_err());
        assert!(settings.apply_spec("languages=,").is_err());
    }
}
