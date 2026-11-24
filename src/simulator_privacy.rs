//! Privacy permissions a guest app asks the simulated user for.
//!
//! Each protected service (notifications, the camera and microphone, photos,
//! location, contacts, calendars, and reminders) starts as not determined, as
//! after a fresh install. The app's first request shows a permission prompt,
//! which Ycode prints as `Permission prompt: …` together with the answer the
//! simulated user gives. Later requests return the stored answer without a
//! prompt, as iOS does.
//!
//! `YCODE_PERMISSIONS` sets the answers, for example
//! `camera=allow;location=deny;default=allow`. A service without an answer uses
//! `default`, which is `allow` unless the preview window asks the person at the
//! computer (`ask`). Answers are `allow`, `deny`, and, for photos and contacts,
//! `limited`. Location `allow` grants what the app asked for: while using the
//! app, or always.
//!
//! `YCODE_PRIVACY` changes stored decisions before the app starts, like `xcrun
//! simctl privacy`: `grant camera,photos;revoke location;reset all`.
//!
//! The decisions are kept with the app container in `.ycode/privacy.plist`, so
//! with `YCODE_APP_CONTAINER` a second launch sees the earlier answers.
//!
//! As on iOS, asking for a service whose usage description key is missing from
//! the Info.plist stops the app with iOS's message, except for location, where
//! iOS logs a message and ignores the request.

use crate::simulator_container::Container;
use std::collections::BTreeMap;

const PRIVACY_FILE: &str = "privacy.plist";

/// A protected resource the app needs the user's permission for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Service {
    Notifications,
    Camera,
    Microphone,
    Photos,
    Location,
    Contacts,
    Calendars,
    Reminders,
}

pub const SERVICES: [Service; 8] = [
    Service::Notifications,
    Service::Camera,
    Service::Microphone,
    Service::Photos,
    Service::Location,
    Service::Contacts,
    Service::Calendars,
    Service::Reminders,
];

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Self::Notifications => "notifications",
            Self::Camera => "camera",
            Self::Microphone => "microphone",
            Self::Photos => "photos",
            Self::Location => "location",
            Self::Contacts => "contacts",
            Self::Calendars => "calendars",
            Self::Reminders => "reminders",
        }
    }

    /// Parses a service name, accepting `xcrun simctl privacy` spellings too.
    pub fn parse(name: &str) -> Option<Self> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "notifications" | "notification" => Self::Notifications,
            "camera" => Self::Camera,
            "microphone" | "mic" => Self::Microphone,
            "photos" | "photo" | "photos-add" => Self::Photos,
            "location" | "location-always" => Self::Location,
            "contacts" | "contacts-limited" => Self::Contacts,
            "calendars" | "calendar" => Self::Calendars,
            "reminders" => Self::Reminders,
            _ => return None,
        })
    }

    /// The prompt's title, with the app's name.
    fn prompt_title(self, app: &str) -> String {
        match self {
            Self::Notifications => format!("“{app}” Would Like to Send You Notifications"),
            Self::Camera => format!("“{app}” Would Like to Access the Camera"),
            Self::Microphone => format!("“{app}” Would Like to Access the Microphone"),
            Self::Photos => format!("“{app}” Would Like to Access Your Photos"),
            Self::Location => format!("Allow “{app}” to use your location?"),
            Self::Contacts => format!("“{app}” Would Like to Access Your Contacts"),
            Self::Calendars => format!("“{app}” Would Like Full Access to Your Calendar"),
            Self::Reminders => format!("“{app}” Would Like Full Access to Your Reminders"),
        }
    }
}

/// What the app may do with a service.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    NotDetermined,
    Denied,
    /// Full access; for location, always.
    Granted,
    /// Selected photos or contacts only.
    Limited,
    /// Location while the app is in use.
    WhenInUse,
    /// Adding calendar events without reading them.
    WriteOnly,
}

impl Access {
    fn name(self) -> &'static str {
        match self {
            Self::NotDetermined => "not-determined",
            Self::Denied => "denied",
            Self::Granted => "granted",
            Self::Limited => "limited",
            Self::WhenInUse => "when-in-use",
            Self::WriteOnly => "write-only",
        }
    }

    fn parse(name: &str) -> Option<Self> {
        [
            Self::NotDetermined,
            Self::Denied,
            Self::Granted,
            Self::Limited,
            Self::WhenInUse,
            Self::WriteOnly,
        ]
        .into_iter()
        .find(|access| access.name() == name)
    }

    /// Whether the app may use the service at all.
    pub fn allows(self) -> bool {
        !matches!(self, Self::NotDetermined | Self::Denied)
    }

    /// The status value the service's framework reports: `UNAuthorizationStatus`,
    /// `AVAuthorizationStatus`, `PHAuthorizationStatus`, `CLAuthorizationStatus`,
    /// `CNAuthorizationStatus`, or `EKAuthorizationStatus`.
    pub fn status(self, service: Service) -> u64 {
        match (service, self) {
            (_, Self::NotDetermined) => 0,
            (Service::Notifications, Self::Denied) => 1,
            (Service::Notifications, _) => 2,
            (_, Self::Denied) => 2,
            (Service::Location, Self::Granted) => 3,
            (Service::Location, _) => 4,
            (Service::Photos | Service::Contacts, Self::Limited) => 4,
            (Service::Calendars | Service::Reminders, Self::WriteOnly) => 4,
            _ => 3,
        }
    }
}

/// What the app asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Request {
    /// Full access; for location, while in use.
    Full,
    /// Location at all times.
    Always,
    /// Adding photos or calendar events only.
    AddOnly,
    /// The deprecated `requestAccessToEntityType:completion:` of EventKit.
    Legacy,
}

/// The simulated user's answer to a prompt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Allow,
    Deny,
    Limited,
    /// Let the person at the computer decide in the preview window.
    Ask,
}

impl Answer {
    fn parse(text: &str) -> Option<Self> {
        Some(match text.trim().to_ascii_lowercase().as_str() {
            "allow" | "grant" | "yes" => Self::Allow,
            "deny" | "no" | "dont-allow" => Self::Deny,
            "limited" | "limit" => Self::Limited,
            "ask" => Self::Ask,
            _ => return None,
        })
    }

    /// The access this answer gives for `request`.
    pub fn access(self, service: Service, request: Request) -> Access {
        match (self, service, request) {
            (Self::Deny | Self::Ask, _, _) => Access::Denied,
            (_, Service::Location, Request::Always) => Access::Granted,
            (_, Service::Location, _) => Access::WhenInUse,
            (_, Service::Calendars | Service::Reminders, Request::AddOnly) => Access::WriteOnly,
            (Self::Limited, Service::Photos | Service::Contacts, _) => Access::Limited,
            _ => Access::Granted,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Allow => "Allow",
            Self::Deny => "Don't Allow",
            Self::Limited => "Limit Access",
            Self::Ask => "Ask",
        }
    }
}

/// The simulated user's answers (`YCODE_PERMISSIONS`).
#[derive(Clone, Debug, PartialEq)]
pub struct Policy {
    answers: BTreeMap<Service, Answer>,
    default: Answer,
}

impl Policy {
    /// Parses `service=answer` pairs separated by `;` or `,`. `default` (or
    /// `all`) sets the answer for services without one.
    pub fn parse(spec: &str, default: Answer) -> Result<Self, String> {
        let mut policy = Self {
            answers: BTreeMap::new(),
            default,
        };
        for pair in spec
            .split([';', ','])
            .map(str::trim)
            .filter(|pair| !pair.is_empty())
        {
            let (name, value) = pair
                .split_once('=')
                .ok_or_else(|| format!("expected service=answer, found {pair:?}"))?;
            let answer = Answer::parse(value).ok_or_else(|| {
                format!("unknown answer {value:?}: use allow, deny, limited, or ask")
            })?;
            match name.trim().to_ascii_lowercase().as_str() {
                "default" | "all" => policy.default = answer,
                _ => {
                    let service =
                        Service::parse(name).ok_or_else(|| format!("unknown service {name:?}"))?;
                    policy.answers.insert(service, answer);
                }
            }
        }
        Ok(policy)
    }

    pub fn answer(&self, service: Service) -> Answer {
        self.answers.get(&service).copied().unwrap_or(self.default)
    }
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            answers: BTreeMap::new(),
            default: Answer::Allow,
        }
    }
}

/// A change to stored decisions (`YCODE_PRIVACY`), like `xcrun simctl privacy`.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Grant(Vec<Service>),
    Revoke(Vec<Service>),
    Reset(Vec<Service>),
}

/// Parses `grant camera,photos;revoke location;reset all`.
pub fn parse_actions(spec: &str) -> Result<Vec<Action>, String> {
    let mut actions = Vec::new();
    for step in spec
        .split(';')
        .map(str::trim)
        .filter(|step| !step.is_empty())
    {
        let (verb, rest) = step
            .split_once(char::is_whitespace)
            .unwrap_or((step, "all"));
        let mut services = Vec::new();
        for name in rest
            .split([',', ' '])
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            if name.eq_ignore_ascii_case("all") {
                services.extend(SERVICES);
            } else {
                services
                    .push(Service::parse(name).ok_or_else(|| format!("unknown service {name:?}"))?);
            }
        }
        actions.push(match verb.to_ascii_lowercase().as_str() {
            "grant" => Action::Grant(services),
            "revoke" | "deny" => Action::Revoke(services),
            "reset" => Action::Reset(services),
            _ => {
                return Err(format!(
                    "unknown action {verb:?}: use grant, revoke, or reset"
                ));
            }
        });
    }
    Ok(actions)
}

/// The usage description keys a request needs, any one of which suffices.
fn usage_keys(service: Service, request: Request) -> &'static [&'static str] {
    match (service, request) {
        (Service::Notifications, _) => &[],
        (Service::Camera, _) => &["NSCameraUsageDescription"],
        (Service::Microphone, _) => &["NSMicrophoneUsageDescription"],
        (Service::Photos, Request::AddOnly) => &[
            "NSPhotoLibraryAddUsageDescription",
            "NSPhotoLibraryUsageDescription",
        ],
        (Service::Photos, _) => &["NSPhotoLibraryUsageDescription"],
        (Service::Location, Request::Always) => &["NSLocationAlwaysAndWhenInUseUsageDescription"],
        (Service::Location, _) => &["NSLocationWhenInUseUsageDescription"],
        (Service::Contacts, _) => &["NSContactsUsageDescription"],
        (Service::Calendars, Request::AddOnly) => &["NSCalendarsWriteOnlyAccessUsageDescription"],
        (Service::Calendars, Request::Legacy) => &[
            "NSCalendarsFullAccessUsageDescription",
            "NSCalendarsUsageDescription",
        ],
        (Service::Calendars, _) => &["NSCalendarsFullAccessUsageDescription"],
        (Service::Reminders, Request::Legacy) => &[
            "NSRemindersFullAccessUsageDescription",
            "NSRemindersUsageDescription",
        ],
        (Service::Reminders, _) => &["NSRemindersFullAccessUsageDescription"],
    }
}

/// What happens when the app asks for a service.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// The app already has an answer, or the simulated user just gave one.
    Answered(Access),
    /// The preview shows a prompt; the answer arrives later.
    Asking,
    /// iOS ignores the request and logs this message.
    Ignored(String),
}

/// A prompt the preview window shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub service: Service,
    pub request: Request,
    pub title: String,
    pub message: String,
}

/// Each service's stored decision and the simulated user's answers.
#[derive(Debug)]
pub struct Privacy {
    decisions: BTreeMap<Service, Access>,
    policy: Policy,
    app_name: String,
    usage: BTreeMap<String, String>,
    /// The prompt the preview shows, while it waits for an answer.
    pub prompt: Option<Prompt>,
}

impl Privacy {
    /// Loads the stored decisions from the container and applies `actions`.
    pub fn new(
        info: Option<&plist::Dictionary>,
        policy: Policy,
        actions: &[Action],
        container: &mut Container,
    ) -> Self {
        let text = |key: &str| {
            info.and_then(|info| info.get(key))
                .and_then(plist::Value::as_string)
                .map(str::to_owned)
        };
        let app_name = text("CFBundleDisplayName")
            .or_else(|| text("CFBundleName"))
            .unwrap_or_else(|| "App".to_owned());
        let usage = info
            .into_iter()
            .flatten()
            .filter(|(key, _)| key.ends_with("UsageDescription"))
            .filter_map(|(key, value)| Some((key.clone(), value.as_string()?.to_owned())))
            .collect();
        let decisions = container
            .read_private(PRIVACY_FILE)
            .and_then(|bytes| plist::from_bytes::<plist::Dictionary>(bytes).ok())
            .map(|stored| {
                stored
                    .iter()
                    .filter_map(|(name, value)| {
                        Some((Service::parse(name)?, Access::parse(value.as_string()?)?))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut privacy = Self {
            decisions,
            policy,
            app_name,
            usage,
            prompt: None,
        };
        if !actions.is_empty() {
            for action in actions {
                let (services, access) = match action {
                    Action::Grant(services) => (services, None),
                    Action::Revoke(services) => (services, Some(Access::Denied)),
                    Action::Reset(services) => (services, Some(Access::NotDetermined)),
                };
                for &service in services {
                    let access = access.unwrap_or(match service {
                        Service::Location => Access::Granted,
                        _ => Access::Granted,
                    });
                    eprintln!("Privacy: set {} to {}", service.name(), access.name());
                    privacy.decisions.insert(service, access);
                }
            }
            privacy.save(container);
        }
        privacy
    }

    pub fn access(&self, service: Service) -> Access {
        self.decisions
            .get(&service)
            .copied()
            .unwrap_or(Access::NotDetermined)
    }

    /// The app asks for `service`. Returns `Err` with iOS's message when iOS
    /// stops the app because the Info.plist lacks the usage description.
    pub fn request(
        &mut self,
        service: Service,
        request: Request,
        container: &mut Container,
    ) -> Result<Outcome, String> {
        let current = self.access(service);
        let upgrade = service == Service::Location
            && request == Request::Always
            && current == Access::WhenInUse;
        if current != Access::NotDetermined && !upgrade {
            return Ok(Outcome::Answered(current));
        }
        if self
            .prompt
            .as_ref()
            .is_some_and(|prompt| prompt.service == service)
        {
            return Ok(Outcome::Asking);
        }
        let keys = usage_keys(service, request);
        let description = keys.iter().find_map(|key| self.usage.get(*key));
        if !keys.is_empty() && description.is_none() {
            if service == Service::Location {
                let message = if request == Request::Always {
                    "This app has attempted to access privacy-sensitive data without a usage description. The app's Info.plist must contain both “NSLocationAlwaysAndWhenInUseUsageDescription” and “NSLocationWhenInUseUsageDescription” keys with string values explaining to the user how the app uses this data"
                } else {
                    "This app has attempted to access privacy-sensitive data without a usage description. The app's Info.plist must contain an “NSLocationWhenInUseUsageDescription” key with a string value explaining to the user how the app uses this data"
                };
                return Ok(Outcome::Ignored(message.to_owned()));
            }
            return Err(format!(
                "This app has crashed because it attempted to access privacy-sensitive data without a usage description. The app's Info.plist must contain an {} key with a string value explaining to the user how the app uses this data.",
                keys[0]
            ));
        }
        let title = service.prompt_title(&self.app_name);
        let message = description.cloned().unwrap_or_default();
        let answer = self.policy.answer(service);
        if answer == Answer::Ask {
            eprintln!("Permission prompt: {title} {message:?} (waiting for the preview)");
            self.prompt = Some(Prompt {
                service,
                request,
                title,
                message,
            });
            return Ok(Outcome::Asking);
        }
        let access = answer.access(service, request);
        eprintln!(
            "Permission prompt: {title} {message:?} answered {} ({}: {})",
            answer.label(),
            service.name(),
            access.name()
        );
        self.decide(service, access, container);
        Ok(Outcome::Answered(access))
    }

    /// The person at the computer answered the preview's prompt.
    pub fn answer_prompt(
        &mut self,
        allow: bool,
        container: &mut Container,
    ) -> Option<(Service, Access)> {
        let prompt = self.prompt.take()?;
        let answer = if allow { Answer::Allow } else { Answer::Deny };
        let access = answer.access(prompt.service, prompt.request);
        eprintln!(
            "Permission prompt: {} answered {} ({}: {})",
            prompt.title,
            answer.label(),
            prompt.service.name(),
            access.name()
        );
        self.decide(prompt.service, access, container);
        Some((prompt.service, access))
    }

    fn decide(&mut self, service: Service, access: Access, container: &mut Container) {
        self.decisions.insert(service, access);
        self.save(container);
    }

    fn save(&self, container: &mut Container) {
        let stored: plist::Dictionary = self
            .decisions
            .iter()
            .filter(|(_, access)| **access != Access::NotDetermined)
            .map(|(service, access)| (service.name().to_owned(), plist::Value::from(access.name())))
            .collect();
        let mut bytes = Vec::new();
        if plist::to_writer_xml(&mut bytes, &stored).is_err()
            || container.write_private(PRIVACY_FILE, &bytes).is_err()
        {
            eprintln!("[ycode] Could not save the privacy decisions.");
        }
    }
}

/// The simulated user's answers from `YCODE_PERMISSIONS`. Without an answer, the
/// user allows each request, unless `preview` is set: then the person at the
/// computer answers in the preview window.
pub fn policy_from_env(preview: bool) -> Result<Policy, String> {
    let default = if preview { Answer::Ask } else { Answer::Allow };
    match std::env::var("YCODE_PERMISSIONS") {
        Ok(spec) => {
            Policy::parse(&spec, default).map_err(|error| format!("YCODE_PERMISSIONS: {error}"))
        }
        Err(_) => Ok(Policy::parse("", default)?),
    }
}

/// The stored decisions to change before the app starts (`YCODE_PRIVACY`).
pub fn actions_from_env() -> Result<Vec<Action>, String> {
    match std::env::var("YCODE_PRIVACY") {
        Ok(spec) => parse_actions(&spec).map_err(|error| format!("YCODE_PRIVACY: {error}")),
        Err(_) => Ok(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> plist::Dictionary {
        plist::from_bytes(
            br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
  <key>CFBundleName</key><string>Runner</string>
  <key>NSCameraUsageDescription</key><string>Scan codes.</string>
  <key>NSLocationWhenInUseUsageDescription</key><string>Find stores.</string>
  <key>NSPhotoLibraryUsageDescription</key><string>Pick photos.</string>
</dict></plist>"#,
        )
        .unwrap()
    }

    #[test]
    fn parses_policies_and_actions() {
        let policy =
            Policy::parse("camera=deny; location=allow,default=deny", Answer::Allow).unwrap();
        assert_eq!(policy.answer(Service::Camera), Answer::Deny);
        assert_eq!(policy.answer(Service::Location), Answer::Allow);
        assert_eq!(policy.answer(Service::Photos), Answer::Deny);
        assert_eq!(Policy::default().answer(Service::Contacts), Answer::Allow);
        assert!(Policy::parse("camera", Answer::Allow).is_err());
        assert!(Policy::parse("camera=maybe", Answer::Allow).is_err());
        assert!(Policy::parse("teleport=allow", Answer::Allow).is_err());
        assert_eq!(
            parse_actions("grant camera,photos; revoke location;reset").unwrap(),
            [
                Action::Grant(vec![Service::Camera, Service::Photos]),
                Action::Revoke(vec![Service::Location]),
                Action::Reset(SERVICES.to_vec()),
            ]
        );
        assert!(parse_actions("forget camera").is_err());
    }

    #[test]
    fn reports_each_framework_status() {
        assert_eq!(Access::NotDetermined.status(Service::Camera), 0);
        assert_eq!(Access::Denied.status(Service::Notifications), 1);
        assert_eq!(Access::Granted.status(Service::Notifications), 2);
        assert_eq!(Access::Denied.status(Service::Camera), 2);
        assert_eq!(Access::Granted.status(Service::Camera), 3);
        assert_eq!(Access::Limited.status(Service::Photos), 4);
        assert_eq!(Access::Granted.status(Service::Location), 3);
        assert_eq!(Access::WhenInUse.status(Service::Location), 4);
        assert_eq!(Access::WriteOnly.status(Service::Calendars), 4);
    }

    #[test]
    fn answers_once_and_remembers_across_launches() {
        let mut container = Container::new();
        let policy =
            Policy::parse("camera=allow;location=deny;photos=limited", Answer::Allow).unwrap();
        let mut privacy = Privacy::new(Some(&info()), policy.clone(), &[], &mut container);
        assert_eq!(privacy.access(Service::Camera), Access::NotDetermined);
        assert_eq!(
            privacy.request(Service::Camera, Request::Full, &mut container),
            Ok(Outcome::Answered(Access::Granted))
        );
        assert_eq!(
            privacy.request(Service::Location, Request::Full, &mut container),
            Ok(Outcome::Answered(Access::Denied))
        );
        assert_eq!(
            privacy.request(Service::Photos, Request::Full, &mut container),
            Ok(Outcome::Answered(Access::Limited))
        );
        assert_eq!(
            privacy.request(Service::Notifications, Request::Full, &mut container),
            Ok(Outcome::Answered(Access::Granted))
        );
        // A second launch with the opposite policy keeps the stored answers.
        let deny = Policy::parse("default=deny", Answer::Allow).unwrap();
        let mut again = Privacy::new(Some(&info()), deny.clone(), &[], &mut container);
        assert_eq!(again.access(Service::Camera), Access::Granted);
        assert_eq!(again.access(Service::Location), Access::Denied);
        assert_eq!(
            again.request(Service::Camera, Request::Full, &mut container),
            Ok(Outcome::Answered(Access::Granted))
        );
        // Resetting forgets them; revoking denies.
        let actions = parse_actions("reset camera;revoke notifications").unwrap();
        let reset = Privacy::new(Some(&info()), deny, &actions, &mut container);
        assert_eq!(reset.access(Service::Camera), Access::NotDetermined);
        assert_eq!(reset.access(Service::Notifications), Access::Denied);
        assert_eq!(reset.access(Service::Photos), Access::Limited);
    }

    #[test]
    fn missing_usage_descriptions_stop_the_app_or_are_ignored() {
        let mut container = Container::new();
        let mut privacy = Privacy::new(Some(&info()), Policy::default(), &[], &mut container);
        let error = privacy
            .request(Service::Microphone, Request::Full, &mut container)
            .unwrap_err();
        assert!(
            error.contains("must contain an NSMicrophoneUsageDescription key"),
            "{error}"
        );
        assert!(matches!(
            privacy.request(Service::Location, Request::Always, &mut container),
            Ok(Outcome::Ignored(_))
        ));
        assert_eq!(privacy.access(Service::Location), Access::NotDetermined);
        assert_eq!(privacy.access(Service::Microphone), Access::NotDetermined);
    }

    #[test]
    fn the_preview_asks_and_applies_the_answer() {
        let mut container = Container::new();
        let policy = Policy::parse("", Answer::Ask).unwrap();
        let mut privacy = Privacy::new(Some(&info()), policy, &[], &mut container);
        assert_eq!(
            privacy.request(Service::Location, Request::Full, &mut container),
            Ok(Outcome::Asking)
        );
        assert_eq!(
            privacy.prompt.as_ref().map(|prompt| prompt.title.as_str()),
            Some("Allow “Runner” to use your location?")
        );
        assert_eq!(
            privacy.request(Service::Location, Request::Full, &mut container),
            Ok(Outcome::Asking)
        );
        assert_eq!(
            privacy.answer_prompt(true, &mut container),
            Some((Service::Location, Access::WhenInUse))
        );
        assert!(privacy.prompt.is_none());
        assert_eq!(privacy.access(Service::Location), Access::WhenInUse);
    }
}
