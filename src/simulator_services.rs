//! System services behind privacy permissions, and notifications.
//!
//! Models the app-visible side of `UNUserNotificationCenter` (authorization,
//! settings, local notification requests with time interval triggers, pending
//! and delivered notifications, the badge, and the delegate's foreground
//! presentation and response callbacks), remote notification registration and
//! injected APNs payloads, and the authorization APIs of AVFoundation, Photos,
//! Core Location, Contacts, and EventKit. [`simulator_privacy`] decides each
//! permission.
//!
//! Completion handlers and delegate callbacks never run inside the call that
//! causes them: they queue as [`Call`]s that the main thread's run loop makes
//! once it is idle, as iOS delivers them asynchronously. Notification triggers
//! use the guest clock. The app is always in the foreground, so a notification
//! that fires goes to the delegate's
//! `userNotificationCenter:willPresentNotification:withCompletionHandler:`.
//! `YCODE_TAP_NOTIFICATION` (or the preview's banner) taps a presented
//! notification, which sends the delegate
//! `userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:`.
//! `YCODE_PUSH` delivers APNs payload files once the app has drawn a frame.

use crate::{
    simulator_foundation_more::{self, MoreObject},
    simulator_webview,
    simulator_container::Container,
    simulator_darwin::SyntheticClass,
    simulator_location::{self, Authorization, Event, Fix, LocationScript, Locations, Scenario},
    simulator_metal,
    simulator_photos::{self, PhotoCommand, PhotoObject, Photos},
    simulator_privacy::{self, Access, Outcome, Privacy, Request, Service},
    simulator_urlsession::{self, UrlObject, UrlSessions},
    simulator_uuid,
};
use std::{
    collections::{BTreeMap, VecDeque},
    path::PathBuf,
    sync::Mutex,
};

/// Strings that Foundation and the service frameworks export as data.
pub const SERVICE_STRING_GLOBALS: &[(&str, &[u8])] = &[
    ("_AVMediaTypeVideo", b"vide"),
    ("_AVMediaTypeAudio", b"soun"),
    ("_AVMediaTypeMuxed", b"muxx"),
    (
        "_UNNotificationDefaultActionIdentifier",
        b"com.apple.UNNotificationDefaultActionIdentifier",
    ),
    (
        "_UNNotificationDismissActionIdentifier",
        b"com.apple.UNNotificationDismissActionIdentifier",
    ),
    ("_UNErrorDomain", b"UNErrorDomain"),
    ("_CNErrorDomain", b"CNErrorDomain"),
    ("_EKErrorDomain", b"EKErrorDomain"),
    ("_kCLErrorDomain", b"kCLErrorDomain"),
    (
        "_UIApplicationLaunchOptionsRemoteNotificationKey",
        b"UIApplicationLaunchOptionsRemoteNotificationKey",
    ),
];

const DEFAULT_ACTION: &[u8] = b"com.apple.UNNotificationDefaultActionIdentifier";

/// `UNNotificationPresentationOptions`.
const PRESENT_BADGE: u64 = 1;
const PRESENT_SOUND: u64 = 1 << 1;
const PRESENT_ALERT: u64 = 1 << 2;
const PRESENT_LIST: u64 = 1 << 3;
const PRESENT_BANNER: u64 = 1 << 4;

/// `AVAudioSessionRecordPermission` four-character codes.
const RECORD_UNDETERMINED: u64 = u32::from_be_bytes(*b"undt") as u64;
const RECORD_DENIED: u64 = u32::from_be_bytes(*b"deny") as u64;
const RECORD_GRANTED: u64 = u32::from_be_bytes(*b"grnt") as u64;

/// Classes this module answers for.
pub fn is_service_class(class: SyntheticClass) -> bool {
    matches!(
        class,
        SyntheticClass::UnUserNotificationCenter
            | SyntheticClass::UnNotificationSettings
            | SyntheticClass::UnNotificationContent
            | SyntheticClass::UnNotificationSound
            | SyntheticClass::UnTimeIntervalNotificationTrigger
            | SyntheticClass::UnNotificationRequest
            | SyntheticClass::UnNotification
            | SyntheticClass::UnNotificationResponse
            | SyntheticClass::AvCaptureDevice
            | SyntheticClass::AvAudioSession
            | SyntheticClass::PhPhotoLibrary
            | SyntheticClass::ClLocationManager
            | SyntheticClass::ClLocation
            | SyntheticClass::NsDate
            | SyntheticClass::NsUuid
            | SyntheticClass::CnContactStore
            | SyntheticClass::EkEventStore
            | SyntheticClass::NsError
            | SyntheticClass::NsNotification
    ) || simulator_urlsession::is_url_class(class)
        || simulator_photos::is_photo_class(class)
        || simulator_metal::is_metal_class(class)
        || simulator_webview::is_web_class(class)
        || simulator_foundation_more::is_more_class(class)
}

/// `UNNotificationContent`'s properties.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Content {
    pub strings: BTreeMap<&'static str, Vec<u8>>,
    pub badge: Option<i64>,
    pub sound: Option<Vec<u8>>,
    pub user_info: plist::Dictionary,
    pub interruption_level: u64,
}

const CONTENT_STRINGS: [&str; 7] = [
    "title",
    "subtitle",
    "body",
    "categoryIdentifier",
    "threadIdentifier",
    "launchImageName",
    "summaryArgument",
];

impl Content {
    fn string(&self, key: &str) -> &[u8] {
        self.strings.get(key).map(Vec::as_slice).unwrap_or_default()
    }
}

/// Instances of the service classes.
#[derive(Clone, Debug, PartialEq)]
pub enum ServiceObject {
    NotificationCenter,
    NotificationSettings {
        status: u64,
    },
    Content(Content),
    Sound {
        name: Vec<u8>,
    },
    TimeIntervalTrigger {
        seconds: f64,
        repeats: bool,
    },
    /// The trigger of a remote notification (`UNPushNotificationTrigger`).
    PushTrigger,
    Request {
        identifier: Vec<u8>,
        content: u64,
        trigger: u64,
    },
    Notification {
        request: u64,
    },
    Response {
        notification: u64,
        action: Vec<u8>,
    },
    LocationManager {
        delegate: u64,
    },
    /// A `CLLocation`.
    Location(LocationValue),
    /// A `CLLocationSourceInformation`: the position is simulated.
    LocationSource,
    /// An `NSDate`, in seconds since 1970.
    Date {
        unix: f64,
    },
    /// An `NSUUID`.
    Uuid([u8; 16]),
    ContactStore,
    EventStore,
    AudioSession,
    Error {
        domain: Vec<u8>,
        code: i64,
        description: Vec<u8>,
    },
    /// An `NSNotification`: one UIKit posts, such as a lifecycle change, or
    /// one the app makes or posts.
    AppNotification {
        name: Vec<u8>,
        /// The `NSString` the app named it with, which `name` returns, or 0
        /// for a new string with `name`'s text.
        name_string: u64,
        object: u64,
        /// The `userInfo` dictionary, or 0.
        user_info: u64,
    },
    /// URL loading objects.
    Url(UrlObject),
    /// Photo pickers, images, and operation queues.
    Photo(PhotoObject),
    /// Metal devices, GPU objects, and `CAMetalLayer`s (simulator_metal.rs).
    Metal(simulator_metal::MetalObject),
    /// WebKit's objects around a web view (simulator_webview.rs).
    Web(simulator_webview::WebObject),
    /// More Foundation classes (simulator_foundation_more.rs).
    More(MoreObject),
}

impl ServiceObject {
    pub fn class(&self) -> SyntheticClass {
        match self {
            Self::NotificationCenter => SyntheticClass::UnUserNotificationCenter,
            Self::NotificationSettings { .. } => SyntheticClass::UnNotificationSettings,
            Self::Content(_) => SyntheticClass::UnNotificationContent,
            Self::Sound { .. } => SyntheticClass::UnNotificationSound,
            Self::TimeIntervalTrigger { .. } | Self::PushTrigger => {
                SyntheticClass::UnTimeIntervalNotificationTrigger
            }
            Self::Request { .. } => SyntheticClass::UnNotificationRequest,
            Self::Notification { .. } => SyntheticClass::UnNotification,
            Self::Response { .. } => SyntheticClass::UnNotificationResponse,
            Self::LocationManager { .. } => SyntheticClass::ClLocationManager,
            Self::Location(_) => SyntheticClass::ClLocation,
            Self::LocationSource => SyntheticClass::NsObject,
            Self::Date { .. } => SyntheticClass::NsDate,
            Self::Uuid(_) => SyntheticClass::NsUuid,
            Self::ContactStore => SyntheticClass::CnContactStore,
            Self::EventStore => SyntheticClass::EkEventStore,
            Self::AudioSession => SyntheticClass::AvAudioSession,
            Self::Error { .. } => SyntheticClass::NsError,
            Self::AppNotification { .. } => SyntheticClass::NsNotification,
            Self::Url(object) => object.class(),
            Self::Photo(object) => object.class(),
            Self::Metal(object) => object.class(),
            Self::Web(object) => object.class(),
            Self::More(object) => object.class(),
        }
    }
}

/// A `CLLocation`'s properties.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocationValue {
    pub fix: Fix,
    pub speed_accuracy: f64,
    pub course_accuracy: f64,
    /// Seconds since 1970.
    pub timestamp: f64,
}

impl LocationValue {
    fn new(fix: Fix, timestamp: f64) -> Self {
        Self {
            fix,
            speed_accuracy: if fix.speed >= 0.0 { 0.5 } else { -1.0 },
            course_accuracy: if fix.course >= 0.0 { 5.0 } else { -1.0 },
            timestamp,
        }
    }
}

/// `-[NSError localizedDescription]`: the user-info description, or
/// Foundation's generic sentence.
pub fn error_localized_description(domain: &[u8], code: i64, description: &[u8]) -> String {
    if description.is_empty() {
        format!(
            "The operation couldn’t be completed. ({} error {code}.)",
            String::from_utf8_lossy(domain)
        )
    } else {
        String::from_utf8_lossy(description).into_owned()
    }
}

/// `-[NSError description]`, as `%@` prints an error.
pub fn error_description(domain: &[u8], code: i64, description: &[u8]) -> String {
    let localized = error_localized_description(domain, code, description);
    let info = if description.is_empty() {
        String::new()
    } else {
        format!(" UserInfo={{NSLocalizedDescription={localized}}}")
    };
    format!(
        "Error Domain={} Code={code} \"{localized}\"{info}",
        String::from_utf8_lossy(domain)
    )
}

/// What the services need from the guest's Objective-C world.
pub trait ServicesGuest {
    fn string(&mut self, bytes: &[u8]) -> Result<u64, String>;
    fn string_bytes(&self, object: u64) -> Option<Vec<u8>>;
    /// The name of a selector.
    fn selector_name(&self, selector: u64) -> Option<Vec<u8>>;
    fn number(&mut self, value: i64) -> Result<u64, String>;
    fn number_value(&self, object: u64) -> Option<i64>;
    fn array(&mut self, items: Vec<u64>) -> Result<u64, String>;
    fn array_items(&self, object: u64) -> Option<Vec<u64>>;
    fn plist(&self, object: u64) -> Option<plist::Value>;
    fn plist_object(&mut self, value: &plist::Value) -> Result<u64, String>;
    fn data(&mut self, bytes: &[u8]) -> Result<u64, String>;
    /// A new service object, which lives as long as the app.
    fn alloc(&mut self, object: ServiceObject) -> Result<u64, String>;
    fn object(&self, address: u64) -> Option<&ServiceObject>;
    fn object_mut(&mut self, address: u64) -> Option<&mut ServiceObject>;
    /// A new global block whose invoke function is the services' host stub.
    fn host_block(&mut self) -> Result<u64, String>;
    /// The absolute string of an `NSURL`.
    fn url_text(&self, object: u64) -> Option<Vec<u8>>;
    /// A new `NSURL`.
    fn url(&mut self, text: &[u8]) -> Result<u64, String>;
    /// The bytes of an `NSData`.
    fn data_bytes(&self, object: u64) -> Option<Vec<u8>>;
    /// A new service object that the app releases like other objects.
    fn alloc_counted(&mut self, object: ServiceObject) -> Result<u64, String> {
        self.alloc(object)
    }
    /// A new `NSMutableDictionary` with string keys.
    fn dictionary(&mut self, _entries: Vec<(Vec<u8>, u64)>) -> Result<u64, String> {
        Err("Dictionaries are unavailable here.".into())
    }
    /// Replaces the bytes of an `NSMutableData`; returns whether it is one.
    fn set_data_bytes(&mut self, _object: u64, _bytes: &[u8]) -> Result<bool, String> {
        Ok(false)
    }
    /// The address of a synthetic class object.
    fn class_address(&self, _class: SyntheticClass) -> u64 {
        0
    }
    /// New zeroed guest heap memory.
    fn heap_alloc(&mut self, _size: usize) -> Result<u64, String> {
        Err("The guest heap is unavailable here.".into())
    }
    fn write_bytes(&mut self, _address: u64, _bytes: &[u8]) -> Result<(), String> {
        Err("Guest memory is unavailable here.".into())
    }
    fn read_bytes(&self, _address: u64, _length: usize) -> Option<Vec<u8>> {
        None
    }
    /// Whether an app object implements a method, as `respondsToSelector:`.
    fn guest_responds(&self, _object: u64, _selector: &[u8]) -> bool {
        true
    }
    /// The host URL of a file URL in the app's file system, for the host's
    /// web engine.
    fn host_url(&self, url: &str) -> String {
        url.to_owned()
    }
}

/// Work for the main thread: a completion handler or a delegate message.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    /// Invoke a block the services copied, then release it.
    Block { block: u64, args: [u64; 3] },
    /// Send the first of `candidates` that `receiver` implements, with its
    /// arguments after the receiver and selector. Prints `on_missing` when it
    /// implements none.
    Message {
        receiver: u64,
        candidates: Vec<(&'static [u8], Vec<u64>)>,
        on_missing: Option<String>,
    },
    /// Dismiss a presented view controller, as UIKit does after the user
    /// answers an alert.
    Dismiss { controller: u64 },
}

impl Call {
    fn message(receiver: u64, selector: &'static [u8], args: Vec<u64>) -> Self {
        Self::Message {
            receiver,
            candidates: vec![(selector, args)],
            on_missing: None,
        }
    }
}

/// What a host block the guest invokes stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
enum HostBlock {
    /// `willPresentNotification:`'s completion handler.
    Present { notification: u64 },
    /// `didReceiveNotificationResponse:`'s completion handler.
    Responded,
    /// `didReceiveRemoteNotification:fetchCompletionHandler:`'s handler.
    Fetched,
}

/// A completion handler waiting for the preview's prompt.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Waiter {
    /// `^(BOOL granted)`.
    Granted { block: u64 },
    /// `^(BOOL granted, NSError *error)`.
    GrantedError { block: u64, service: Service },
    /// `^(Status status)`, where photos report the legacy status unless
    /// `access_level` is set.
    Status {
        block: u64,
        service: Service,
        legacy: bool,
    },
    /// Location managers hear about the change through their delegates.
    Location,
}

#[derive(Clone, Debug, PartialEq)]
struct Scheduled {
    request: u64,
    identifier: Vec<u8>,
    fire_at: u64,
    interval: Option<u64>,
}

/// Commands from the preview window.
#[derive(Clone, Debug, PartialEq)]
pub enum ServiceCommand {
    /// Answer the shown permission prompt: Allow or Don't Allow.
    AnswerPrompt(bool),
    /// Tap a presented notification.
    TapNotification(String),
    /// Move the simulated device (Features → Location).
    SetLocation(Scenario),
    /// Answer a photo picker or an alert, or add a photo to the library.
    Photo(PhotoCommand),
}

/// Host events for a run (`--push`, `--tap-notification`, `--privacy`, and
/// the matching environment variables).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ServiceScript {
    /// APNs payloads to deliver once the app has drawn a frame.
    pub pushes: VecDeque<plist::Dictionary>,
    /// Identifiers of notifications the user taps once presented; `*` taps any.
    pub taps: Vec<String>,
    /// Changes to the stored privacy decisions before the app starts.
    pub privacy: Vec<simulator_privacy::Action>,
    /// The simulated location at launch and its scripted changes.
    pub location: LocationScript,
}

impl ServiceScript {
    /// Reads the payload files and adds the whitespace-separated `YCODE_PUSH`
    /// and `YCODE_TAP_NOTIFICATION`, and `YCODE_PRIVACY`, to the command line's.
    pub fn new(
        mut pushes: Vec<PathBuf>,
        mut taps: Vec<String>,
        privacy: &[String],
    ) -> Result<Self, String> {
        if let Ok(paths) = std::env::var("YCODE_PUSH") {
            pushes.extend(paths.split_whitespace().map(PathBuf::from));
        }
        if let Ok(ids) = std::env::var("YCODE_TAP_NOTIFICATION") {
            taps.extend(ids.split_whitespace().map(str::to_owned));
        }
        let mut actions = simulator_privacy::actions_from_env()?;
        for spec in privacy {
            actions.extend(
                simulator_privacy::parse_actions(spec)
                    .map_err(|error| format!("--privacy: {error}"))?,
            );
        }
        let pushes = pushes
            .iter()
            .map(|path| {
                let text = std::fs::read_to_string(path)
                    .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
                parse_payload(&text).map_err(|error| format!("{}: {error}", path.display()))
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            pushes,
            taps,
            privacy: actions,
            location: LocationScript::default(),
        })
    }

    /// Adds the simulated location from `--location` or `YCODE_LOCATION`, and
    /// `YCODE_LOCATION_AFTER_FIRST_FRAME`.
    pub fn with_location(mut self, command_line: Option<&str>) -> Result<Self, String> {
        self.location = LocationScript::new(command_line)?;
        Ok(self)
    }
}

/// Parses an APNs payload, as `xcrun simctl push` takes it.
pub fn parse_payload(text: &str) -> Result<plist::Dictionary, String> {
    fn convert(value: &serde_json::Value) -> Option<plist::Value> {
        Some(match value {
            serde_json::Value::Null => return None,
            serde_json::Value::Bool(value) => plist::Value::Boolean(*value),
            serde_json::Value::Number(number) => match number.as_i64() {
                Some(value) => plist::Value::Integer(value.into()),
                None => plist::Value::Real(number.as_f64()?),
            },
            serde_json::Value::String(text) => plist::Value::String(text.clone()),
            serde_json::Value::Array(items) => {
                plist::Value::Array(items.iter().filter_map(convert).collect())
            }
            serde_json::Value::Object(entries) => plist::Value::Dictionary(
                entries
                    .iter()
                    .filter_map(|(key, value)| Some((key.clone(), convert(value)?)))
                    .collect(),
            ),
        })
    }
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|error| format!("invalid JSON: {error}"))?;
    let Some(plist::Value::Dictionary(mut payload)) = convert(&value) else {
        return Err("an APNs payload must be a JSON object".into());
    };
    if !matches!(payload.get("aps"), Some(plist::Value::Dictionary(_))) {
        return Err("an APNs payload needs an \"aps\" dictionary".into());
    }
    // simctl's routing key isn't part of what the app receives.
    payload.remove("Simulator Target Bundle");
    Ok(payload)
}

/// A notification the preview shows as a banner.
#[derive(Clone, Debug, PartialEq)]
pub struct Banner {
    pub identifier: String,
    pub title: String,
    pub body: String,
}

/// What the preview window shows: the open prompt, the latest banners, and the
/// badge.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Display {
    pub prompt: Option<simulator_privacy::Prompt>,
    pub banners: Vec<Banner>,
    pub badge: i64,
}

#[cfg(not(test))]
static DISPLAY: Mutex<Option<Display>> = Mutex::new(None);

#[cfg(test)]
thread_local! {
    static DISPLAY: Mutex<Option<Display>> = const { Mutex::new(None) };
}

fn with_display(update: impl FnOnce(&mut Display)) {
    let apply = |display: &Mutex<Option<Display>>| {
        if let Ok(mut display) = display.lock() {
            update(display.get_or_insert_with(Display::default));
        }
    };
    #[cfg(not(test))]
    apply(&DISPLAY);
    #[cfg(test)]
    DISPLAY.with(apply);
}

/// What the preview should show now.
pub fn display() -> Display {
    let read = |display: &Mutex<Option<Display>>| {
        display
            .lock()
            .ok()
            .and_then(|display| display.clone())
            .unwrap_or_default()
    };
    #[cfg(not(test))]
    return read(&DISPLAY);
    #[cfg(test)]
    DISPLAY.with(read)
}

/// The services' state for one app run.
pub struct Services {
    pub privacy: Privacy,
    center: Option<u64>,
    audio_session: Option<u64>,
    delegate: u64,
    pending: Vec<Scheduled>,
    /// Presented notifications: identifier and `UNNotification`.
    delivered: Vec<(Vec<u8>, u64)>,
    badge: i64,
    calls: VecDeque<Call>,
    waiters: Vec<(Service, Waiter)>,
    host_blocks: BTreeMap<u64, HostBlock>,
    location_managers: Vec<u64>,
    location_status: u64,
    locations: Locations,
    aps_environment: Option<String>,
    bundle_identifier: String,
    remote_registered: bool,
    script: ServiceScript,
    pushes_delivered: u64,
    /// Scripted taps on presented notifications: when, and which.
    taps: Vec<(u64, Vec<u8>)>,
    /// The guest time of the latest call into the services.
    now: u64,
    /// `NSURLSession` data tasks.
    url: UrlSessions,
    /// The photo library, pickers, alerts, and operation queues.
    pub photos: Photos,
    /// The Metal device and the blocks Metal calls.
    pub metal: simulator_metal::Metal,
    /// The app's web views (simulator_webview.rs).
    pub web: simulator_webview::WebViews,
}

/// How long the simulated user takes to tap a banner.
const TAP_DELAY_NS: u64 = 500_000_000;

impl Services {
    pub fn new(
        info: Option<&plist::Dictionary>,
        entitlements: Option<&plist::Dictionary>,
        bundle_identifier: &str,
        preview: bool,
        script: ServiceScript,
        container: &mut Container,
    ) -> Result<Self, String> {
        // A new run starts without prompts, banners, or a badge.
        with_display(|display| *display = Display::default());
        let policy = simulator_privacy::policy_from_env(preview)?;
        let privacy = Privacy::new(info, policy, &script.privacy, container);
        let location_status = privacy.access(Service::Location).status(Service::Location);
        Ok(Self {
            privacy,
            center: None,
            audio_session: None,
            delegate: 0,
            pending: Vec::new(),
            delivered: Vec::new(),
            badge: 0,
            calls: VecDeque::new(),
            waiters: Vec::new(),
            host_blocks: BTreeMap::new(),
            location_managers: Vec::new(),
            location_status,
            locations: Locations::new(&script.location, preview),
            aps_environment: entitlements
                .and_then(|entitlements| entitlements.get("aps-environment"))
                .and_then(plist::Value::as_string)
                .map(str::to_owned),
            bundle_identifier: bundle_identifier.to_owned(),
            remote_registered: false,
            script,
            pushes_delivered: 0,
            taps: Vec::new(),
            now: 0,
            url: UrlSessions::default(),
            photos: Photos::new(preview)?,
            metal: simulator_metal::Metal::default(),
            web: simulator_webview::WebViews::default(),
        })
    }

    /// Whether the main thread has service work to do at `now`.
    pub fn has_work(&self, now: u64, host_events: bool) -> bool {
        !self.calls.is_empty()
            || self.web.has_calls()
            || crate::webview_host::has_events()
            || self.url.has_results()
            || self.photos.has_work(host_events)
            || self
                .locations
                .has_work(now, host_events, self.location_access())
            || self
                .pending
                .iter()
                .any(|scheduled| scheduled.fire_at <= now)
            || self.taps.iter().any(|(at, _)| *at <= now)
            || (host_events && !self.script.pushes.is_empty())
    }

    /// Whether an `NSURLSession` request is running on the host.
    pub fn network_pending(&self) -> bool {
        self.url.pending() || self.web.busy()
    }

    /// Whether a finished `NSURLSession` request waits for the main thread.
    pub fn network_results(&self) -> bool {
        self.url.has_results() || crate::webview_host::has_events()
    }

    /// When the next notification fires.
    pub fn next_deadline(&self, now: u64) -> Option<u64> {
        self.pending
            .iter()
            .map(|scheduled| scheduled.fire_at)
            .chain(self.taps.iter().map(|(at, _)| *at))
            .chain(
                self.locations
                    .next_deadline(now, self.location_access()),
            )
            .min()
    }

    /// Queues a call for the main thread's next idle moment.
    pub fn push_call(&mut self, call: Call) {
        self.calls.push_back(call);
    }

    /// The next call for the main thread, firing due notifications and, with
    /// `host_events`, delivering scripted pushes.
    pub fn next_call(
        &mut self,
        now: u64,
        host_events: bool,
        guest: &mut dyn ServicesGuest,
        container: &mut Container,
    ) -> Result<Option<Call>, String> {
        self.now = self.now.max(now);
        if let Some(call) = self.calls.pop_front() {
            return Ok(Some(call));
        }
        if crate::webview_host::has_events() {
            self.web.poll(guest)?;
        }
        if let Some(call) = self.web.next_call() {
            return Ok(Some(call));
        }
        if let Some(call) = self.url.next_call(guest)? {
            return Ok(Some(call));
        }
        if let Some(call) = self.photos.next_call(host_events, guest, container)? {
            return Ok(Some(call));
        }
        let access = self.location_access();
        for event in self.locations.poll(now, host_events, access) {
            self.location_event(event, now, guest)?;
        }
        if let Some(call) = self.calls.pop_front() {
            return Ok(Some(call));
        }
        if let Some(index) = self.taps.iter().position(|(at, _)| *at <= now) {
            let (_, identifier) = self.taps.remove(index);
            self.tap(&identifier, guest)?;
        } else if let Some(index) = self
            .pending
            .iter()
            .enumerate()
            .filter(|(_, scheduled)| scheduled.fire_at <= now)
            .min_by_key(|(_, scheduled)| scheduled.fire_at)
            .map(|(index, _)| index)
        {
            let scheduled = self.pending.remove(index);
            if let Some(interval) = scheduled.interval {
                self.pending.push(Scheduled {
                    fire_at: scheduled.fire_at.saturating_add(interval).max(now + 1),
                    ..scheduled.clone()
                });
            }
            self.present(scheduled.request, guest)?;
        } else if host_events && let Some(payload) = self.script.pushes.pop_front() {
            self.push(payload, guest)?;
        }
        Ok(self.calls.pop_front())
    }

    /// The app is in the foreground, so iOS asks the delegate how to present
    /// the notification.
    fn present(&mut self, request: u64, guest: &mut dyn ServicesGuest) -> Result<(), String> {
        let Some(ServiceObject::Request {
            identifier,
            content,
            ..
        }) = guest.object(request).cloned()
        else {
            return Ok(());
        };
        let content = match guest.object(content) {
            Some(ServiceObject::Content(content)) => content.clone(),
            _ => Content::default(),
        };
        let name = String::from_utf8_lossy(&identifier).into_owned();
        eprintln!(
            "Notification arrived: {name} (“{}”: {})",
            String::from_utf8_lossy(content.string("title")),
            String::from_utf8_lossy(content.string("body"))
        );
        let notification = guest.alloc(ServiceObject::Notification { request })?;
        if self.delegate == 0 {
            eprintln!(
                "The app has no notification center delegate, so iOS doesn't show {name} while the app is in the foreground."
            );
            return Ok(());
        }
        let handler = guest.host_block()?;
        self.host_blocks
            .insert(handler, HostBlock::Present { notification });
        let center = self.center(guest)?;
        self.calls.push_back(Call::Message {
            receiver: self.delegate,
            candidates: vec![(
                b"userNotificationCenter:willPresentNotification:withCompletionHandler:",
                vec![center, notification, handler],
            )],
            on_missing: Some(format!(
                "The notification center delegate implements no userNotificationCenter:willPresentNotification:withCompletionHandler:, so iOS doesn't show {name} while the app is in the foreground."
            )),
        });
        Ok(())
    }

    /// Delivers an APNs payload: background content to the app delegate, and
    /// an alert, sound, or badge through the notification center.
    fn push(
        &mut self,
        payload: plist::Dictionary,
        guest: &mut dyn ServicesGuest,
    ) -> Result<(), String> {
        self.pushes_delivered += 1;
        let aps = payload
            .get("aps")
            .and_then(plist::Value::as_dictionary)
            .cloned()
            .unwrap_or_default();
        eprintln!(
            "Delivered remote notification: {}",
            plist_summary(&plist::Value::Dictionary(payload.clone()))
        );
        let user_info = guest.plist_object(&plist::Value::Dictionary(payload.clone()))?;
        let background = aps
            .get("content-available")
            .and_then(plist::Value::as_signed_integer)
            == Some(1);
        if background {
            let handler = guest.host_block()?;
            self.host_blocks.insert(handler, HostBlock::Fetched);
            self.calls.push_back(Call::Message {
                receiver: APP_DELEGATE,
                candidates: vec![
                    (
                        b"application:didReceiveRemoteNotification:fetchCompletionHandler:",
                        vec![APPLICATION, user_info, handler],
                    ),
                    (
                        b"application:didReceiveRemoteNotification:",
                        vec![APPLICATION, user_info],
                    ),
                ],
                on_missing: Some(
                    "The app delegate implements no application:didReceiveRemoteNotification:fetchCompletionHandler:; dropped the background notification.".into(),
                ),
            });
        }
        let mut content = Content {
            user_info: payload,
            ..Content::default()
        };
        match aps.get("alert") {
            Some(plist::Value::String(body)) => {
                content.strings.insert("body", body.clone().into_bytes());
            }
            Some(plist::Value::Dictionary(alert)) => {
                for key in ["title", "subtitle", "body"] {
                    if let Some(text) = alert.get(key).and_then(plist::Value::as_string) {
                        content.strings.insert(key, text.as_bytes().to_vec());
                    }
                }
            }
            _ => {}
        }
        content.badge = aps.get("badge").and_then(plist::Value::as_signed_integer);
        content.sound = aps
            .get("sound")
            .and_then(plist::Value::as_string)
            .map(|name| name.as_bytes().to_vec());
        if let Some(category) = aps.get("category").and_then(plist::Value::as_string) {
            content
                .strings
                .insert("categoryIdentifier", category.as_bytes().to_vec());
        }
        if let Some(thread) = aps.get("thread-id").and_then(plist::Value::as_string) {
            content
                .strings
                .insert("threadIdentifier", thread.as_bytes().to_vec());
        }
        let visible =
            aps.contains_key("alert") || content.badge.is_some() || content.sound.is_some();
        if visible && self.privacy.access(Service::Notifications).allows() {
            let content = guest.alloc(ServiceObject::Content(content))?;
            let trigger = guest.alloc(ServiceObject::PushTrigger)?;
            let request = guest.alloc(ServiceObject::Request {
                identifier: format!("ycode-push-{}", self.pushes_delivered).into_bytes(),
                content,
                trigger,
            })?;
            self.present(request, guest)?;
        } else if visible {
            eprintln!(
                "Notifications are not allowed for this application; iOS doesn't show the remote notification."
            );
        }
        Ok(())
    }

    /// Applies a preview command.
    pub fn command(
        &mut self,
        command: ServiceCommand,
        guest: &mut dyn ServicesGuest,
        container: &mut Container,
    ) -> Result<(), String> {
        match command {
            ServiceCommand::AnswerPrompt(allow) => {
                if let Some((service, access)) = self.privacy.answer_prompt(allow, container) {
                    self.resolve(service, access, guest)?;
                }
                self.publish_prompt();
            }
            ServiceCommand::TapNotification(identifier) => {
                self.tap(identifier.as_bytes(), guest)?;
            }
            ServiceCommand::SetLocation(scenario) => self.locations.set(scenario, self.now),
            ServiceCommand::Photo(command) => self.photos.command(command, guest, container)?,
        }
        Ok(())
    }

    fn publish_prompt(&self) {
        let prompt = self.privacy.prompt.clone();
        with_display(|display| display.prompt = prompt);
    }

    /// The user taps a presented notification.
    fn tap(&mut self, identifier: &[u8], guest: &mut dyn ServicesGuest) -> Result<(), String> {
        let Some(index) = self
            .delivered
            .iter()
            .position(|(id, _)| id == identifier || identifier == b"*")
        else {
            eprintln!(
                "No presented notification {} to tap.",
                String::from_utf8_lossy(identifier)
            );
            return Ok(());
        };
        // The default action removes the notification from Notification Center.
        let (identifier, notification) = self.delivered.remove(index);
        let name = String::from_utf8_lossy(&identifier).into_owned();
        eprintln!("Tapped notification: {name}");
        with_display(|display| display.banners.retain(|banner| banner.identifier != name));
        if self.delegate == 0 {
            eprintln!("The app has no notification center delegate to receive the response.");
            return Ok(());
        }
        let response = guest.alloc(ServiceObject::Response {
            notification,
            action: DEFAULT_ACTION.to_vec(),
        })?;
        let handler = guest.host_block()?;
        self.host_blocks.insert(handler, HostBlock::Responded);
        let center = self.center(guest)?;
        self.calls.push_back(Call::Message {
            receiver: self.delegate,
            candidates: vec![(
                b"userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:",
                vec![center, response, handler],
            )],
            on_missing: Some(
                "The notification center delegate implements no userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:.".into(),
            ),
        });
        Ok(())
    }

    /// The guest invoked a block from [`ServicesGuest::host_block`].
    pub fn host_block_invoked(
        &mut self,
        block: u64,
        argument: u64,
        guest: &mut dyn ServicesGuest,
    ) -> Result<u64, String> {
        if self.web.decided(block, argument) || self.web.dialog_answered(block, argument, guest) {
            return Ok(0);
        }
        let Some(&kind) = self.host_blocks.get(&block) else {
            return Err(format!("Unknown service completion handler {block:#x}."));
        };
        match kind {
            HostBlock::Present { notification } => {
                self.host_blocks.remove(&block);
                self.presented(notification, argument, guest)?;
            }
            HostBlock::Responded => {
                self.host_blocks.remove(&block);
            }
            HostBlock::Fetched => {
                self.host_blocks.remove(&block);
                let result = match argument {
                    0 => "new data",
                    1 => "no data",
                    _ => "failed",
                };
                eprintln!("The app finished handling the remote notification: {result}");
            }
        }
        Ok(0)
    }

    /// The delegate chose how to present `notification`.
    fn presented(
        &mut self,
        notification: u64,
        options: u64,
        guest: &mut dyn ServicesGuest,
    ) -> Result<(), String> {
        let Some(ServiceObject::Notification { request }) = guest.object(notification).cloned()
        else {
            return Ok(());
        };
        let Some(ServiceObject::Request {
            identifier,
            content,
            ..
        }) = guest.object(request).cloned()
        else {
            return Ok(());
        };
        let content = match guest.object(content) {
            Some(ServiceObject::Content(content)) => content.clone(),
            _ => Content::default(),
        };
        let name = String::from_utf8_lossy(&identifier).into_owned();
        let labels: Vec<&str> = [
            (PRESENT_BANNER | PRESENT_ALERT, "banner"),
            (PRESENT_LIST, "list"),
            (PRESENT_SOUND, "sound"),
            (PRESENT_BADGE, "badge"),
        ]
        .into_iter()
        .filter(|(bits, _)| options & bits != 0)
        .map(|(_, label)| label)
        .collect();
        if labels.is_empty() {
            eprintln!("The app chose not to present notification {name}.");
            return Ok(());
        }
        eprintln!(
            "Presented notification in the foreground: {name} ({})",
            labels.join(", ")
        );
        if options & PRESENT_BADGE != 0
            && let Some(badge) = content.badge
        {
            self.set_badge(badge);
        }
        if options & (PRESENT_BANNER | PRESENT_ALERT | PRESENT_LIST) != 0 {
            self.delivered.retain(|(id, _)| *id != identifier);
            self.delivered.push((identifier.clone(), notification));
        }
        if options & (PRESENT_BANNER | PRESENT_ALERT) != 0 {
            let banner = Banner {
                identifier: name.clone(),
                title: String::from_utf8_lossy(content.string("title")).into_owned(),
                body: String::from_utf8_lossy(content.string("body")).into_owned(),
            };
            with_display(|display| {
                display
                    .banners
                    .retain(|shown| shown.identifier != banner.identifier);
                display.banners.push(banner);
            });
            if let Some(index) = self
                .script
                .taps
                .iter()
                .position(|tap| tap.as_bytes() == identifier || tap == "*")
            {
                self.script.taps.remove(index);
                self.taps
                    .push((self.now.saturating_add(TAP_DELAY_NS), identifier.clone()));
            }
        }
        Ok(())
    }

    fn set_badge(&mut self, badge: i64) {
        if badge != self.badge {
            eprintln!("App icon badge: {badge}");
        }
        self.badge = badge;
        with_display(|display| display.badge = badge);
    }

    fn center(&mut self, guest: &mut dyn ServicesGuest) -> Result<u64, String> {
        if let Some(center) = self.center {
            return Ok(center);
        }
        let center = guest.alloc(ServiceObject::NotificationCenter)?;
        self.center = Some(center);
        Ok(center)
    }

    /// Queues `block(args…)` when the app passed a block.
    fn complete(&mut self, block: u64, args: [u64; 3]) {
        if block != 0 {
            self.calls.push_back(Call::Block { block, args });
        }
    }

    fn error(
        guest: &mut dyn ServicesGuest,
        domain: &str,
        code: i64,
        description: &str,
    ) -> Result<u64, String> {
        guest.alloc(ServiceObject::Error {
            domain: domain.as_bytes().to_vec(),
            code,
            description: description.as_bytes().to_vec(),
        })
    }

    /// Asks for `service` and answers `waiter` now or once the preview's
    /// prompt is answered.
    fn ask(
        &mut self,
        service: Service,
        request: Request,
        waiter: Waiter,
        guest: &mut dyn ServicesGuest,
        container: &mut Container,
    ) -> Result<(), String> {
        match self.privacy.request(service, request, container)? {
            Outcome::Answered(access) => {
                self.waiters.push((service, waiter));
                self.resolve(service, access, guest)?;
            }
            Outcome::Asking => {
                self.waiters.push((service, waiter));
                self.publish_prompt();
            }
            Outcome::Ignored(message) => eprintln!("{message}"),
        }
        Ok(())
    }

    /// Answers everything waiting for `service`.
    fn resolve(
        &mut self,
        service: Service,
        access: Access,
        guest: &mut dyn ServicesGuest,
    ) -> Result<(), String> {
        let granted = u64::from(access.allows());
        let waiters: Vec<Waiter> = self
            .waiters
            .iter()
            .filter(|(waiting, _)| *waiting == service)
            .map(|(_, waiter)| *waiter)
            .collect();
        self.waiters.retain(|(waiting, _)| *waiting != service);
        for waiter in waiters {
            match waiter {
                Waiter::Granted { block } => self.complete(block, [granted, 0, 0]),
                Waiter::GrantedError { block, service } => {
                    let error = if access.allows() || service != Service::Contacts {
                        0
                    } else {
                        Self::error(guest, "CNErrorDomain", 100, "Access Denied")?
                    };
                    self.complete(block, [granted, error, 0]);
                }
                Waiter::Status {
                    block,
                    service,
                    legacy,
                } => {
                    let status = if legacy && access == Access::Limited {
                        // The legacy Photos status reports limited access as
                        // authorized.
                        3
                    } else {
                        access.status(service)
                    };
                    self.complete(block, [status, 0, 0]);
                }
                Waiter::Location => self.location_changed(access.status(Service::Location)),
            }
        }
        Ok(())
    }

    /// Tells every location manager's delegate about a new status.
    fn location_changed(&mut self, status: u64) {
        if status == self.location_status {
            return;
        }
        self.location_status = status;
        for manager in self.location_managers.clone() {
            self.location_callback(manager, status, 0);
        }
    }

    fn location_callback(&mut self, manager: u64, status: u64, delegate: u64) {
        let delegate = if delegate != 0 {
            delegate
        } else {
            // The delegate is looked up when the callback is made.
            DELEGATE_OF | manager
        };
        self.calls.push_back(Call::Message {
            receiver: delegate,
            candidates: vec![
                (b"locationManagerDidChangeAuthorization:", vec![manager]),
                (
                    b"locationManager:didChangeAuthorizationStatus:",
                    vec![manager, status],
                ),
            ],
            on_missing: None,
        });
    }

    /// Resolves the receiver of a queued message: the app delegate, the shared
    /// application, or a location manager's current delegate.
    pub fn receiver(
        &self,
        receiver: u64,
        app_delegate: u64,
        application: u64,
        guest: &dyn ServicesGuest,
    ) -> u64 {
        match receiver {
            APP_DELEGATE => app_delegate,
            APPLICATION => application,
            _ if receiver & DELEGATE_OF != 0 => match guest.object(receiver & !DELEGATE_OF) {
                Some(ServiceObject::LocationManager { delegate }) => *delegate,
                _ => 0,
            },
            _ => receiver,
        }
    }

    /// Replaces the placeholders in a message's arguments.
    pub fn argument(&self, value: u64, app_delegate: u64, application: u64) -> u64 {
        match value {
            APP_DELEGATE => app_delegate,
            APPLICATION => application,
            _ => value,
        }
    }

    /// Handles a class method of a service class, or returns `None` when the
    /// selector isn't one this module knows.
    pub fn class_message(
        &mut self,
        class: SyntheticClass,
        selector: &[u8],
        args: &Args,
        guest: &mut dyn ServicesGuest,
        container: &mut Container,
    ) -> Result<Option<Reply>, String> {
        if simulator_metal::is_metal_class(class) {
            return simulator_metal::class_message(&mut self.metal, class, selector, args, guest);
        }
        if simulator_webview::is_web_class(class)
            && let Some(reply) = self.web.class_message(class, selector, guest)?
        {
            return Ok(Some(reply));
        }
        if simulator_foundation_more::is_more_class(class)
            && let Some(reply) = simulator_foundation_more::class_message(class, selector, args, guest)?
        {
            return Ok(Some(reply));
        }
        let x = &args.x;
        if simulator_urlsession::is_url_class(class)
            && let Some(reply) = self.url.class_message(class, selector, args, guest)?
        {
            return Ok(Some(reply));
        }
        if (simulator_photos::is_photo_class(class)
            || (class == SyntheticClass::PhPhotoLibrary && selector == b"sharedPhotoLibrary"))
            && let Some(reply) = self.photos.class_message(class, selector, args, guest, container)?
        {
            return Ok(Some(reply));
        }
        let value = match (class, selector) {
            (_, b"class" | b"self") => return Ok(Some(Reply::Value(x[0]))),
            (SyntheticClass::NsDate, b"alloc" | b"allocWithZone:" | b"new") => {
                guest.alloc(ServiceObject::Date {
                    unix: unix_time(args.now),
                })?
            }
            (_, b"alloc" | b"allocWithZone:" | b"new") => match new_instance(class) {
                Some(object) => guest.alloc(object)?,
                None => return Ok(None),
            },
            (SyntheticClass::UnUserNotificationCenter, b"currentNotificationCenter") => {
                self.center(guest)?
            }
            (
                SyntheticClass::UnNotificationSound,
                b"defaultSound" | b"defaultCriticalSound" | b"defaultRingtoneSound",
            ) => guest.alloc(ServiceObject::Sound {
                name: b"default".to_vec(),
            })?,
            (
                SyntheticClass::UnNotificationSound,
                b"soundNamed:" | b"criticalSoundNamed:" | b"ringtoneSoundNamed:",
            ) => {
                let name = guest.string_bytes(x[2]).unwrap_or_default();
                guest.alloc(ServiceObject::Sound { name })?
            }
            (
                SyntheticClass::UnTimeIntervalNotificationTrigger,
                b"triggerWithTimeInterval:repeats:",
            ) => {
                let seconds = args.d0;
                let repeats = x[2] & 0xff != 0;
                if seconds.is_nan() || seconds <= 0.0 {
                    return Err("Guest raised NSInternalInconsistencyException: time interval must be greater than 0".into());
                }
                if repeats && seconds < 60.0 {
                    return Err("Guest raised NSInternalInconsistencyException: time interval must be at least 60 if repeating".into());
                }
                guest.alloc(ServiceObject::TimeIntervalTrigger { seconds, repeats })?
            }
            (SyntheticClass::UnNotificationRequest, b"requestWithIdentifier:content:trigger:") => {
                let identifier = guest
                    .string_bytes(x[2])
                    .ok_or("UNNotificationRequest needs an identifier.")?;
                let content = match guest.object(x[3]) {
                    Some(ServiceObject::Content(content)) => content.clone(),
                    _ => return Err("UNNotificationRequest needs notification content.".into()),
                };
                // The request keeps its own copy of the content.
                let content = guest.alloc(ServiceObject::Content(content))?;
                guest.alloc(ServiceObject::Request {
                    identifier,
                    content,
                    trigger: x[4],
                })?
            }
            (SyntheticClass::AvCaptureDevice, b"authorizationStatusForMediaType:") => {
                let service = media_service(guest, x[2])?;
                self.privacy.access(service).status(service)
            }
            (SyntheticClass::AvCaptureDevice, b"requestAccessForMediaType:completionHandler:") => {
                let service = media_service(guest, x[2])?;
                self.ask(
                    service,
                    Request::Full,
                    Waiter::Granted { block: x[3] },
                    guest,
                    container,
                )?;
                0
            }
            // The simulator has no cameras or microphones to capture from.
            (
                SyntheticClass::AvCaptureDevice,
                b"defaultDeviceWithMediaType:" | b"defaultDeviceWithDeviceType:mediaType:position:",
            ) => 0,
            (SyntheticClass::AvAudioSession, b"sharedInstance") => {
                if let Some(session) = self.audio_session {
                    session
                } else {
                    let session = guest.alloc(ServiceObject::AudioSession)?;
                    self.audio_session = Some(session);
                    session
                }
            }
            (SyntheticClass::PhPhotoLibrary, b"authorizationStatus") => {
                match self.privacy.access(Service::Photos) {
                    Access::Limited => 3,
                    access => access.status(Service::Photos),
                }
            }
            (SyntheticClass::PhPhotoLibrary, b"authorizationStatusForAccessLevel:") => {
                self.privacy.access(Service::Photos).status(Service::Photos)
            }
            (SyntheticClass::PhPhotoLibrary, b"requestAuthorization:") => {
                let waiter = Waiter::Status {
                    block: x[2],
                    service: Service::Photos,
                    legacy: true,
                };
                self.ask(Service::Photos, Request::Full, waiter, guest, container)?;
                0
            }
            (SyntheticClass::PhPhotoLibrary, b"requestAuthorizationForAccessLevel:handler:") => {
                let request = if x[2] == 1 {
                    Request::AddOnly
                } else {
                    Request::Full
                };
                let waiter = Waiter::Status {
                    block: x[3],
                    service: Service::Photos,
                    legacy: false,
                };
                self.ask(Service::Photos, request, waiter, guest, container)?;
                0
            }
            (SyntheticClass::ClLocationManager, b"authorizationStatus") => self
                .privacy
                .access(Service::Location)
                .status(Service::Location),
            (SyntheticClass::ClLocationManager, b"locationServicesEnabled") => 1,
            (SyntheticClass::ClLocationManager, b"significantLocationChangeMonitoringAvailable") => 1,
            (
                SyntheticClass::ClLocationManager,
                b"headingAvailable" | b"isRangingAvailable" | b"isMonitoringAvailableForClass:",
            ) => 0,
            (SyntheticClass::NsUuid, b"UUID") => guest.alloc(ServiceObject::Uuid(simulator_uuid::random()))?,
            (SyntheticClass::NsDate, _) => match date_class_message(selector, args) {
                Some(unix) => guest.alloc(ServiceObject::Date { unix })?,
                None => return Ok(None),
            },
            (SyntheticClass::CnContactStore, b"authorizationStatusForEntityType:") => self
                .privacy
                .access(Service::Contacts)
                .status(Service::Contacts),
            (SyntheticClass::EkEventStore, b"authorizationStatusForEntityType:") => {
                let service = event_service(x[2]);
                self.privacy.access(service).status(service)
            }
            (SyntheticClass::NsError, b"errorWithDomain:code:userInfo:") => {
                let domain = guest.string_bytes(x[2]).unwrap_or_default();
                let description = match guest.plist(x[4]) {
                    Some(plist::Value::Dictionary(info)) => info
                        .get("NSLocalizedDescription")
                        .and_then(plist::Value::as_string)
                        .map(|text| text.as_bytes().to_vec())
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                guest.alloc(ServiceObject::Error {
                    domain,
                    code: x[3] as i64,
                    description,
                })?
            }
            _ => return Ok(None),
        };
        Ok(Some(Reply::Value(value)))
    }

    /// Handles an instance message to a service object, or returns `None` when
    /// the selector isn't one this module knows.
    pub fn instance_message(
        &mut self,
        receiver: u64,
        selector: &[u8],
        args: &Args,
        guest: &mut dyn ServicesGuest,
        container: &mut Container,
    ) -> Result<Option<Reply>, String> {
        if matches!(guest.object(receiver), Some(ServiceObject::Metal(_))) {
            return simulator_metal::instance_message(&mut self.metal, receiver, selector, args, guest);
        }
        if matches!(guest.object(receiver), Some(ServiceObject::Photo(_))) {
            return self.photos.instance_message(receiver, selector, args, guest, container);
        }
        if let Some(ServiceObject::Web(object)) = guest.object(receiver).cloned()
            && let Some(reply) = self.web.instance_message(receiver, &object, selector, args, guest)?
        {
            return Ok(Some(reply));
        }
        if let Some(ServiceObject::More(object)) = guest.object(receiver).cloned()
            && let Some(reply) =
                simulator_foundation_more::instance_message(&object, receiver, selector, args, guest)?
        {
            return Ok(Some(reply));
        }
        let Some(object) = guest.object(receiver).cloned() else {
            return Ok(None);
        };
        self.now = self.now.max(args.now);
        let x = &args.x;
        let string = |guest: &mut dyn ServicesGuest, bytes: &[u8]| guest.string(bytes);
        if let Some(reply) = self.location_instance_message(&object, receiver, selector, args, guest)? {
            return Ok(Some(reply));
        }
        if let ServiceObject::Url(url) = &object
            && let Some(reply) = self.url.instance_message(url, receiver, selector, args, guest)?
        {
            return Ok(Some(reply));
        }
        let value = match (&object, selector) {
            (_, b"init" | b"self" | b"retain" | b"autorelease") => receiver,
            (_, b"respondsToSelector:") => {
                return Ok(Some(Reply::Value(u64::from(responds(
                    &object, x[2], guest,
                )))));
            }
            (
                ServiceObject::Content(content),
                b"copy" | b"copyWithZone:" | b"mutableCopy" | b"mutableCopyWithZone:",
            ) => guest.alloc(ServiceObject::Content(content.clone()))?,
            (_, b"copy" | b"copyWithZone:") => receiver,
            (ServiceObject::AppNotification { name_string, .. }, b"name") if *name_string != 0 => *name_string,
            (ServiceObject::AppNotification { name, .. }, b"name") => guest.string(name)?,
            (ServiceObject::AppNotification { object, .. }, b"object") => *object,
            (ServiceObject::AppNotification { user_info, .. }, b"userInfo") => *user_info,
            (ServiceObject::NotificationCenter, b"delegate") => self.delegate,
            (ServiceObject::NotificationCenter, b"setDelegate:") => {
                self.delegate = x[2];
                0
            }
            (
                ServiceObject::NotificationCenter,
                b"requestAuthorizationWithOptions:completionHandler:",
            ) => {
                let waiter = Waiter::GrantedError {
                    block: x[3],
                    service: Service::Notifications,
                };
                self.ask(
                    Service::Notifications,
                    Request::Full,
                    waiter,
                    guest,
                    container,
                )?;
                0
            }
            (
                ServiceObject::NotificationCenter,
                b"getNotificationSettingsWithCompletionHandler:",
            ) => {
                let status = self
                    .privacy
                    .access(Service::Notifications)
                    .status(Service::Notifications);
                let settings = guest.alloc(ServiceObject::NotificationSettings { status })?;
                self.complete(x[2], [settings, 0, 0]);
                0
            }
            (
                ServiceObject::NotificationCenter,
                b"addNotificationRequest:withCompletionHandler:",
            ) => {
                let error = self.add_request(x[2], guest, args.now)?;
                self.complete(x[3], [error, 0, 0]);
                0
            }
            (
                ServiceObject::NotificationCenter,
                b"getPendingNotificationRequestsWithCompletionHandler:",
            ) => {
                let items = self
                    .pending
                    .iter()
                    .map(|scheduled| scheduled.request)
                    .collect();
                let array = guest.array(items)?;
                self.complete(x[2], [array, 0, 0]);
                0
            }
            (
                ServiceObject::NotificationCenter,
                b"removePendingNotificationRequestsWithIdentifiers:",
            ) => {
                let identifiers = identifiers(guest, x[2]);
                self.pending
                    .retain(|scheduled| !identifiers.contains(&scheduled.identifier));
                0
            }
            (ServiceObject::NotificationCenter, b"removeAllPendingNotificationRequests") => {
                self.pending.clear();
                0
            }
            (
                ServiceObject::NotificationCenter,
                b"getDeliveredNotificationsWithCompletionHandler:",
            ) => {
                let items = self
                    .delivered
                    .iter()
                    .map(|(_, notification)| *notification)
                    .collect();
                let array = guest.array(items)?;
                self.complete(x[2], [array, 0, 0]);
                0
            }
            (
                ServiceObject::NotificationCenter,
                b"removeDeliveredNotificationsWithIdentifiers:",
            ) => {
                let identifiers = identifiers(guest, x[2]);
                self.delivered.retain(|(id, _)| !identifiers.contains(id));
                0
            }
            (ServiceObject::NotificationCenter, b"removeAllDeliveredNotifications") => {
                self.delivered.clear();
                0
            }
            (ServiceObject::NotificationCenter, b"setBadgeCount:withCompletionHandler:") => {
                self.set_badge(x[2] as i64);
                self.complete(x[3], [0, 0, 0]);
                0
            }
            (ServiceObject::NotificationCenter, b"setNotificationCategories:") => 0,
            (
                ServiceObject::NotificationCenter,
                b"getNotificationCategoriesWithCompletionHandler:",
            ) => {
                let array = guest.array(Vec::new())?;
                self.complete(x[2], [array, 0, 0]);
                0
            }
            (ServiceObject::NotificationCenter, b"supportsContentExtensions") => 0,
            (ServiceObject::NotificationSettings { status }, selector) => {
                let enabled = if *status == 2 || *status == 3 { 2 } else { 1 };
                match selector {
                    b"authorizationStatus" => *status,
                    b"alertSetting"
                    | b"soundSetting"
                    | b"badgeSetting"
                    | b"lockScreenSetting"
                    | b"notificationCenterSetting" => enabled,
                    // UNAlertStyleBanner when notifications are allowed.
                    b"alertStyle" => u64::from(enabled == 2),
                    b"carPlaySetting"
                    | b"criticalAlertSetting"
                    | b"announcementSetting"
                    | b"timeSensitiveSetting"
                    | b"scheduledDeliverySetting"
                    | b"directMessagesSetting" => 0,
                    // UNShowPreviewsSettingAlways.
                    b"showPreviewsSetting" => 0,
                    b"providesAppNotificationSettings" => 0,
                    _ => return Ok(None),
                }
            }
            (ServiceObject::Content(content), selector) => {
                let text = String::from_utf8_lossy(selector);
                if let Some(key) = text
                    .strip_prefix("set")
                    .and_then(|key| key.strip_suffix(':'))
                {
                    let mut key = key.to_owned();
                    if let Some(first) = key.get_mut(..1) {
                        first.make_ascii_lowercase();
                    }
                    let mut content = content.clone();
                    if let Some(&name) = CONTENT_STRINGS.iter().find(|name| **name == key) {
                        content
                            .strings
                            .insert(name, guest.string_bytes(x[2]).unwrap_or_default());
                    } else {
                        match key.as_str() {
                            "badge" => content.badge = guest.number_value(x[2]),
                            "sound" => {
                                content.sound = match guest.object(x[2]) {
                                    Some(ServiceObject::Sound { name }) => Some(name.clone()),
                                    _ => None,
                                }
                            }
                            "userInfo" => {
                                content.user_info = match guest.plist(x[2]) {
                                    Some(plist::Value::Dictionary(values)) => values,
                                    _ if x[2] == 0 => plist::Dictionary::new(),
                                    _ => return Err("UNNotificationContent userInfo must be a property list dictionary.".into()),
                                }
                            }
                            "interruptionLevel" => content.interruption_level = x[2],
                            "attachments" | "targetContentIdentifier" | "relevanceScore"
                            | "summaryArgumentCount" | "filterCriteria" => {}
                            _ => return Ok(None),
                        }
                    }
                    if let Some(ServiceObject::Content(stored)) = guest.object_mut(receiver) {
                        *stored = content;
                    }
                    0
                } else if let Some(&name) = CONTENT_STRINGS
                    .iter()
                    .find(|name| name.as_bytes() == selector)
                {
                    string(guest, content.string(name))?
                } else {
                    match selector {
                        b"badge" => match content.badge {
                            Some(badge) => guest.number(badge)?,
                            None => 0,
                        },
                        b"sound" => match &content.sound {
                            Some(name) => {
                                guest.alloc(ServiceObject::Sound { name: name.clone() })?
                            }
                            None => 0,
                        },
                        b"userInfo" => guest
                            .plist_object(&plist::Value::Dictionary(content.user_info.clone()))?,
                        b"attachments" => guest.array(Vec::new())?,
                        b"interruptionLevel" => content.interruption_level,
                        b"summaryArgumentCount" => 0,
                        b"targetContentIdentifier" | b"filterCriteria" => 0,
                        b"relevanceScore" => return Ok(Some(Reply::Float(0.0))),
                        _ => return Ok(None),
                    }
                }
            }
            (ServiceObject::TimeIntervalTrigger { seconds, .. }, b"timeInterval") => {
                return Ok(Some(Reply::Float(*seconds)));
            }
            (ServiceObject::TimeIntervalTrigger { repeats, .. }, b"repeats") => u64::from(*repeats),
            (ServiceObject::PushTrigger, b"repeats") => 0,
            (ServiceObject::TimeIntervalTrigger { .. }, b"nextTriggerDate") => 0,
            (ServiceObject::Request { identifier, .. }, b"identifier") => {
                string(guest, identifier)?
            }
            (ServiceObject::Request { content, .. }, b"content") => *content,
            (ServiceObject::Request { trigger, .. }, b"trigger") => *trigger,
            (ServiceObject::Notification { request }, b"request") => *request,
            // Ycode has no NSDate yet.
            (ServiceObject::Notification { .. }, b"date") => 0,
            (ServiceObject::Response { notification, .. }, b"notification") => *notification,
            (ServiceObject::Response { action, .. }, b"actionIdentifier") => string(guest, action)?,
            (ServiceObject::Response { .. }, b"targetScene") => 0,
            (ServiceObject::LocationManager { delegate }, b"delegate") => *delegate,
            (ServiceObject::LocationManager { .. }, b"setDelegate:") => {
                if let Some(ServiceObject::LocationManager { delegate }) =
                    guest.object_mut(receiver)
                {
                    *delegate = x[2];
                }
                if !self.location_managers.contains(&receiver) {
                    self.location_managers.push(receiver);
                }
                // iOS tells a new delegate the current authorization.
                if x[2] != 0 {
                    let status = self
                        .privacy
                        .access(Service::Location)
                        .status(Service::Location);
                    self.location_callback(receiver, status, 0);
                }
                0
            }
            (ServiceObject::LocationManager { .. }, b"authorizationStatus") => self
                .privacy
                .access(Service::Location)
                .status(Service::Location),
            // CLAccuracyAuthorizationFullAccuracy.
            (ServiceObject::LocationManager { .. }, b"accuracyAuthorization") => 0,
            (
                ServiceObject::LocationManager { .. },
                b"requestWhenInUseAuthorization" | b"requestAlwaysAuthorization",
            ) => {
                if !self.location_managers.contains(&receiver) {
                    self.location_managers.push(receiver);
                }
                let request = if selector == b"requestAlwaysAuthorization" {
                    Request::Always
                } else {
                    Request::Full
                };
                self.ask(
                    Service::Location,
                    request,
                    Waiter::Location,
                    guest,
                    container,
                )?;
                0
            }
            (ServiceObject::ContactStore, b"requestAccessForEntityType:completionHandler:") => {
                let waiter = Waiter::GrantedError {
                    block: x[3],
                    service: Service::Contacts,
                };
                self.ask(Service::Contacts, Request::Full, waiter, guest, container)?;
                0
            }
            (ServiceObject::EventStore, b"requestAccessToEntityType:completion:") => {
                let service = event_service(x[2]);
                let waiter = Waiter::GrantedError {
                    block: x[3],
                    service,
                };
                self.ask(service, Request::Legacy, waiter, guest, container)?;
                0
            }
            (
                ServiceObject::EventStore,
                b"requestFullAccessToEventsWithCompletion:"
                | b"requestWriteOnlyAccessToEventsWithCompletion:"
                | b"requestFullAccessToRemindersWithCompletion:",
            ) => {
                let service = if selector == b"requestFullAccessToRemindersWithCompletion:" {
                    Service::Reminders
                } else {
                    Service::Calendars
                };
                let request = if selector == b"requestWriteOnlyAccessToEventsWithCompletion:" {
                    Request::AddOnly
                } else {
                    Request::Full
                };
                let waiter = Waiter::GrantedError {
                    block: x[2],
                    service,
                };
                self.ask(service, request, waiter, guest, container)?;
                0
            }
            (ServiceObject::AudioSession, b"recordPermission") => {
                match self.privacy.access(Service::Microphone) {
                    Access::NotDetermined => RECORD_UNDETERMINED,
                    Access::Denied => RECORD_DENIED,
                    _ => RECORD_GRANTED,
                }
            }
            (ServiceObject::AudioSession, b"requestRecordPermission:") => {
                self.ask(
                    Service::Microphone,
                    Request::Full,
                    Waiter::Granted { block: x[2] },
                    guest,
                    container,
                )?;
                0
            }
            (
                ServiceObject::AudioSession,
                b"setCategory:error:"
                | b"setCategory:withOptions:error:"
                | b"setCategory:mode:options:error:"
                | b"setMode:error:"
                | b"setActive:error:"
                | b"setActive:withOptions:error:",
            ) => 1,
            (ServiceObject::AudioSession, b"category" | b"mode") => 0,
            (ServiceObject::Error { domain, .. }, b"domain") => string(guest, domain)?,
            (ServiceObject::Error { code, .. }, b"code") => *code as u64,
            (
                ServiceObject::Error {
                    domain,
                    description,
                    code,
                },
                b"localizedDescription",
            ) => {
                let text = error_localized_description(domain, *code, description);
                string(guest, text.as_bytes())?
            }
            (
                ServiceObject::Error {
                    domain,
                    description,
                    code,
                },
                b"description" | b"debugDescription",
            ) => {
                let text = error_description(domain, *code, description);
                string(guest, text.as_bytes())?
            }
            (
                ServiceObject::Error { .. },
                b"localizedFailureReason"
                | b"localizedRecoverySuggestion"
                | b"localizedRecoveryOptions"
                | b"helpAnchor"
                | b"underlyingErrors",
            ) => 0,
            (ServiceObject::Error { .. }, b"userInfo") => {
                guest.plist_object(&plist::Value::Dictionary(plist::Dictionary::new()))?
            }
            _ => return Ok(None),
        };
        Ok(Some(Reply::Value(value)))
    }

    /// Schedules a request and returns the `NSError` for the completion
    /// handler, or 0.
    fn add_request(
        &mut self,
        request: u64,
        guest: &mut dyn ServicesGuest,
        now: u64,
    ) -> Result<u64, String> {
        let Some(ServiceObject::Request {
            identifier,
            trigger,
            ..
        }) = guest.object(request).cloned()
        else {
            return Err("addNotificationRequest: needs a UNNotificationRequest.".into());
        };
        if !self.privacy.access(Service::Notifications).allows() {
            return Self::error(
                guest,
                "UNErrorDomain",
                1,
                "Notifications are not allowed for this application",
            );
        }
        let (delay, interval) = match guest.object(trigger) {
            None => (0, None),
            Some(ServiceObject::TimeIntervalTrigger { seconds, repeats }) => {
                let delay = (seconds * 1e9).round().min(u64::MAX as f64) as u64;
                (delay, repeats.then_some(delay))
            }
            Some(_) => {
                return Err("Ycode supports time interval notification triggers only.".into());
            }
        };
        // A request with the identifier of a pending one replaces it.
        self.pending
            .retain(|scheduled| scheduled.identifier != identifier);
        eprintln!(
            "Scheduled notification {} in {} s",
            String::from_utf8_lossy(&identifier),
            delay as f64 / 1e9
        );
        self.pending.push(Scheduled {
            request,
            identifier,
            fire_at: now.saturating_add(delay),
            interval,
        });
        Ok(0)
    }

    /// Handles the `UIApplication` messages for notifications, or returns
    /// `None` for other selectors.
    pub fn application_message(
        &mut self,
        selector: &[u8],
        args: &Args,
        guest: &mut dyn ServicesGuest,
    ) -> Result<Option<Reply>, String> {
        let value = match selector {
            b"registerForRemoteNotifications" => {
                match &self.aps_environment {
                    Some(environment) => {
                        let token = device_token(&self.bundle_identifier);
                        let hex: String = token.iter().map(|byte| format!("{byte:02x}")).collect();
                        eprintln!(
                            "Registered for remote notifications ({environment}) with device token {hex}"
                        );
                        self.remote_registered = true;
                        let token = guest.data(&token)?;
                        self.calls.push_back(Call::message(
                            APP_DELEGATE,
                            b"application:didRegisterForRemoteNotificationsWithDeviceToken:",
                            vec![APPLICATION, token],
                        ));
                    }
                    None => {
                        let description =
                            "no valid “aps-environment” entitlement string found for application";
                        eprintln!("Could not register for remote notifications: {description}");
                        let error = Self::error(guest, "NSCocoaErrorDomain", 3000, description)?;
                        self.calls.push_back(Call::message(
                            APP_DELEGATE,
                            b"application:didFailToRegisterForRemoteNotificationsWithError:",
                            vec![APPLICATION, error],
                        ));
                    }
                }
                0
            }
            b"unregisterForRemoteNotifications" => {
                self.remote_registered = false;
                0
            }
            b"isRegisteredForRemoteNotifications" => u64::from(self.remote_registered),
            b"applicationIconBadgeNumber" => self.badge as u64,
            b"setApplicationIconBadgeNumber:" => {
                self.set_badge(args.x[2] as i64);
                0
            }
            _ => return Ok(None),
        };
        Ok(Some(Reply::Value(value)))
    }
}

// Simulated location: CLLocationManager updates, CLLocation, and NSDate.
impl Services {
    fn location_access(&self) -> Authorization {
        match self.privacy.access(Service::Location) {
            Access::NotDetermined => Authorization::NotDetermined,
            Access::Denied => Authorization::Denied,
            _ => Authorization::Allowed,
        }
    }

    /// Queues the delegate call for a location update or failure.
    fn location_event(
        &mut self,
        event: Event,
        now: u64,
        guest: &mut dyn ServicesGuest,
    ) -> Result<(), String> {
        match event {
            Event::Update { manager, fix } => {
                eprintln!(
                    "Location update: {:.6},{:.6} ±{} m, speed {:.1} m/s, course {:.0}",
                    fix.latitude, fix.longitude, fix.horizontal_accuracy, fix.speed, fix.course
                );
                let location =
                    guest.alloc(ServiceObject::Location(LocationValue::new(fix, unix_time(now))))?;
                let locations = guest.array(vec![location])?;
                self.calls.push_back(Call::Message {
                    receiver: DELEGATE_OF | manager,
                    candidates: vec![(
                        b"locationManager:didUpdateLocations:",
                        vec![manager, locations],
                    )],
                    on_missing: None,
                });
            }
            Event::Fail { manager, code } => {
                let reason = if code == simulator_location::ERROR_DENIED {
                    "denied"
                } else {
                    "location unknown"
                };
                eprintln!("Location update failed: kCLErrorDomain error {code} ({reason})");
                let description =
                    format!("The operation couldn’t be completed. (kCLErrorDomain error {code}.)");
                let error = Self::error(guest, "kCLErrorDomain", code, &description)?;
                self.calls.push_back(Call::Message {
                    receiver: DELEGATE_OF | manager,
                    candidates: vec![(b"locationManager:didFailWithError:", vec![manager, error])],
                    on_missing: None,
                });
            }
        }
        Ok(())
    }

    /// Messages to location managers, locations, and dates.
    fn location_instance_message(
        &mut self,
        object: &ServiceObject,
        receiver: u64,
        selector: &[u8],
        args: &Args,
        guest: &mut dyn ServicesGuest,
    ) -> Result<Option<Reply>, String> {
        let (x, d, now) = (&args.x, &args.d, args.now);
        let float = |value: f64| Ok(Some(Reply::Float(value)));
        let value = match object {
            ServiceObject::LocationManager { .. } => {
                let track = |services: &mut Self| {
                    if !services.location_managers.contains(&receiver) {
                        services.location_managers.push(receiver);
                    }
                };
                match selector {
                    b"startUpdatingLocation" | b"requestLocation" => {
                        track(self);
                        let one_shot = selector == b"requestLocation";
                        self.locations.start(receiver, now, one_shot, false);
                        0
                    }
                    b"stopUpdatingLocation" => {
                        self.locations.stop(receiver, false);
                        0
                    }
                    b"startMonitoringSignificantLocationChanges" => {
                        track(self);
                        self.locations.start(receiver, now, false, true);
                        0
                    }
                    b"stopMonitoringSignificantLocationChanges" => {
                        self.locations.stop(receiver, true);
                        0
                    }
                    b"location" => match self.location_access() {
                        Authorization::Allowed => match self.locations.current(now) {
                            Some(fix) => guest.alloc(ServiceObject::Location(LocationValue::new(
                                fix,
                                unix_time(now),
                            )))?,
                            None => 0,
                        },
                        _ => 0,
                    },
                    b"desiredAccuracy" => {
                        return float(self.locations.manager(receiver).desired_accuracy);
                    }
                    b"setDesiredAccuracy:" => {
                        self.locations.manager(receiver).desired_accuracy = d[0];
                        0
                    }
                    b"distanceFilter" => {
                        return float(self.locations.manager(receiver).distance_filter);
                    }
                    b"setDistanceFilter:" => {
                        self.locations.manager(receiver).distance_filter = d[0];
                        0
                    }
                    // Ycode's apps are always in the foreground, so background
                    // updates change nothing.
                    b"allowsBackgroundLocationUpdates" => {
                        u64::from(self.locations.manager(receiver).background)
                    }
                    b"setAllowsBackgroundLocationUpdates:" => {
                        self.locations.manager(receiver).background = x[2] & 0xff != 0;
                        0
                    }
                    b"pausesLocationUpdatesAutomatically" => {
                        u64::from(self.locations.manager(receiver).pauses)
                    }
                    b"setPausesLocationUpdatesAutomatically:" => {
                        self.locations.manager(receiver).pauses = x[2] & 0xff != 0;
                        0
                    }
                    b"activityType" => self.locations.manager(receiver).activity_type,
                    b"setActivityType:" => {
                        self.locations.manager(receiver).activity_type = x[2];
                        0
                    }
                    b"showsBackgroundLocationIndicator" | b"heading" => 0,
                    b"setShowsBackgroundLocationIndicator:"
                    | b"startUpdatingHeading"
                    | b"stopUpdatingHeading"
                    | b"setHeadingFilter:"
                    | b"setHeadingOrientation:"
                    | b"dismissHeadingCalibrationDisplay" => 0,
                    _ => return Ok(None),
                }
            }
            ServiceObject::Location(location) => {
                let fix = location.fix;
                match selector {
                    b"init" => {
                        set_location(guest, receiver, Fix::default(), unix_time(now));
                        receiver
                    }
                    b"initWithLatitude:longitude:" => {
                        let fix = Fix {
                            latitude: d[0],
                            longitude: d[1],
                            ..Fix::default()
                        };
                        set_location(guest, receiver, fix, unix_time(now));
                        receiver
                    }
                    b"initWithCoordinate:altitude:horizontalAccuracy:verticalAccuracy:timestamp:"
                    | b"initWithCoordinate:altitude:horizontalAccuracy:verticalAccuracy:course:speed:timestamp:" => {
                        let full = selector.ends_with(b"course:speed:timestamp:");
                        let fix = Fix {
                            latitude: d[0],
                            longitude: d[1],
                            altitude: d[2],
                            horizontal_accuracy: d[3],
                            vertical_accuracy: d[4],
                            course: if full { d[5] } else { -1.0 },
                            speed: if full { d[6] } else { -1.0 },
                        };
                        let timestamp = match guest.object(x[2]) {
                            Some(ServiceObject::Date { unix }) => *unix,
                            _ => unix_time(now),
                        };
                        set_location(guest, receiver, fix, timestamp);
                        receiver
                    }
                    b"coordinate" => return Ok(Some(Reply::Pair(fix.latitude, fix.longitude))),
                    b"altitude" | b"ellipsoidalAltitude" => return float(fix.altitude),
                    b"horizontalAccuracy" => return float(fix.horizontal_accuracy),
                    b"verticalAccuracy" => return float(fix.vertical_accuracy),
                    b"speed" => return float(fix.speed),
                    b"speedAccuracy" => return float(location.speed_accuracy),
                    b"course" => return float(fix.course),
                    b"courseAccuracy" => return float(location.course_accuracy),
                    b"timestamp" => guest.alloc(ServiceObject::Date {
                        unix: location.timestamp,
                    })?,
                    b"distanceFromLocation:" | b"getDistanceFrom:" => {
                        let Some(ServiceObject::Location(other)) = guest.object(x[2]) else {
                            return Err("distanceFromLocation: needs a CLLocation.".into());
                        };
                        return float(simulator_location::distance(
                            fix.latitude,
                            fix.longitude,
                            other.fix.latitude,
                            other.fix.longitude,
                        ));
                    }
                    b"floor" => 0,
                    b"sourceInformation" => guest.alloc(ServiceObject::LocationSource)?,
                    b"description" | b"debugDescription" => {
                        let text = format!(
                            "<{:+.8},{:+.8}> +/- {:.2}m (speed {:.2} mps / course {:.2}) @ {}",
                            fix.latitude,
                            fix.longitude,
                            fix.horizontal_accuracy,
                            fix.speed,
                            fix.course,
                            date_description(location.timestamp)
                        );
                        guest.string(text.as_bytes())?
                    }
                    _ => return Ok(None),
                }
            }
            ServiceObject::LocationSource => match selector {
                b"isSimulatedBySoftware" => 1,
                b"isProducedByAccessory" => 0,
                _ => return Ok(None),
            },
            ServiceObject::Uuid(bytes) => {
                let bytes = *bytes;
                match selector {
                    b"initWithUUIDString:" => {
                        match guest.string_bytes(x[2]).as_deref().and_then(simulator_uuid::parse) {
                            Some(parsed) => {
                                if let Some(ServiceObject::Uuid(stored)) = guest.object_mut(receiver) {
                                    *stored = parsed;
                                }
                                receiver
                            }
                            None => 0,
                        }
                    }
                    b"initWithUUIDBytes:" => {
                        let parsed: [u8; 16] = guest
                            .read_bytes(x[2], 16)
                            .and_then(|read| read.try_into().ok())
                            .ok_or("NSUUID read its bytes outside guest memory.")?;
                        if let Some(ServiceObject::Uuid(stored)) = guest.object_mut(receiver) {
                            *stored = parsed;
                        }
                        receiver
                    }
                    b"UUIDString" | b"description" | b"debugDescription" => {
                        guest.string(simulator_uuid::format(&bytes).as_bytes())?
                    }
                    b"getUUIDBytes:" => {
                        guest.write_bytes(x[2], &bytes)?;
                        0
                    }
                    b"isEqual:" => u64::from(
                        matches!(guest.object(x[2]), Some(ServiceObject::Uuid(other)) if *other == bytes),
                    ),
                    b"compare:" => match guest.object(x[2]) {
                        Some(ServiceObject::Uuid(other)) => match bytes.cmp(other) {
                            std::cmp::Ordering::Less => u64::MAX,
                            std::cmp::Ordering::Equal => 0,
                            std::cmp::Ordering::Greater => 1,
                        },
                        _ => 1,
                    },
                    b"hash" => u64::from_le_bytes(bytes[..8].try_into().unwrap()),
                    b"copy" | b"copyWithZone:" => receiver,
                    _ => return Ok(None),
                }
            }
            ServiceObject::Date { unix } => {
                let unix = *unix;
                let set = |guest: &mut dyn ServicesGuest, value: f64| {
                    if let Some(ServiceObject::Date { unix }) = guest.object_mut(receiver) {
                        *unix = value;
                    }
                    receiver
                };
                let other = |guest: &dyn ServicesGuest| match guest.object(x[2]) {
                    Some(ServiceObject::Date { unix }) => Some(*unix),
                    _ => None,
                };
                match selector {
                    b"init" => set(guest, unix_time(now)),
                    b"initWithTimeIntervalSince1970:" => set(guest, d[0]),
                    b"initWithTimeIntervalSinceNow:" => set(guest, unix_time(now) + d[0]),
                    b"initWithTimeIntervalSinceReferenceDate:" => {
                        set(guest, simulator_location::REFERENCE_DATE_UNIX + d[0])
                    }
                    b"timeIntervalSince1970" => return float(unix),
                    b"timeIntervalSinceReferenceDate" => {
                        return float(unix - simulator_location::REFERENCE_DATE_UNIX);
                    }
                    b"timeIntervalSinceNow" => return float(unix - unix_time(now)),
                    b"timeIntervalSinceDate:" => {
                        return float(unix - other(guest).unwrap_or(unix));
                    }
                    b"dateByAddingTimeInterval:" => {
                        guest.alloc(ServiceObject::Date { unix: unix + d[0] })?
                    }
                    b"compare:" => match other(guest) {
                        Some(other) if unix < other => u64::MAX,
                        Some(other) if unix > other => 1,
                        _ => 0,
                    },
                    b"isEqualToDate:" | b"isEqual:" => u64::from(other(guest) == Some(unix)),
                    b"earlierDate:" | b"laterDate:" => {
                        let other_is_earlier = other(guest).is_some_and(|other| other < unix);
                        if other_is_earlier == (selector == b"earlierDate:") {
                            x[2]
                        } else {
                            receiver
                        }
                    }
                    b"hash" => unix as i64 as u64,
                    b"description" | b"debugDescription" => {
                        guest.string(date_description(unix).as_bytes())?
                    }
                    _ => return Ok(None),
                }
            }
            _ => return Ok(None),
        };
        Ok(Some(Reply::Value(value)))
    }
}

fn set_location(guest: &mut dyn ServicesGuest, receiver: u64, fix: Fix, timestamp: f64) {
    if let Some(ServiceObject::Location(stored)) = guest.object_mut(receiver) {
        *stored = LocationValue::new(fix, timestamp);
    }
}

/// The Unix time of guest time `now`.
fn unix_time(now: u64) -> f64 {
    simulator_location::CLOCK_START_UNIX + now as f64 / 1e9
}

/// `NSDate`'s class methods that make a date: its Unix time.
fn date_class_message(selector: &[u8], args: &Args) -> Option<f64> {
    let now = unix_time(args.now);
    Some(match selector {
        b"date" | b"now" => now,
        b"dateWithTimeIntervalSince1970:" => args.d[0],
        b"dateWithTimeIntervalSinceNow:" => now + args.d[0],
        b"dateWithTimeIntervalSinceReferenceDate:" => {
            simulator_location::REFERENCE_DATE_UNIX + args.d[0]
        }
        b"distantPast" => -62_135_769_600.0,
        b"distantFuture" => 64_092_211_200.0,
        _ => return None,
    })
}

/// `2025-10-09 08:53:20 +0000`, as `-[NSDate description]` prints a date.
fn date_description(unix: f64) -> String {
    let seconds = unix.floor() as i64;
    let days = seconds.div_euclid(86_400);
    let time = seconds.rem_euclid(86_400);
    // The civil date (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} +0000",
        time / 3600,
        time / 60 % 60,
        time % 60
    )
}

/// A placeholder receiver for the app delegate, resolved when the call is made.
pub const APP_DELEGATE: u64 = u64::MAX - 1;
/// A placeholder argument for the shared `UIApplication`.
pub const APPLICATION: u64 = u64::MAX - 2;
/// Marks a location manager whose delegate receives the call.
const DELEGATE_OF: u64 = 1 << 62;

/// The integer and floating-point arguments of a message, and the guest time.
pub struct Args {
    pub x: [u64; 8],
    pub d0: f64,
    /// The floating-point argument registers d0 to d7.
    pub d: [f64; 8],
    pub now: u64,
}

/// A message's result.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Reply {
    Value(u64),
    /// Two integers, such as an `NSRange`, returned in x0 and x1.
    Range(u64, u64),
    Float(f64),
    /// A structure of two doubles, such as `CLLocationCoordinate2D`, returned
    /// in d0 and d1.
    Pair(f64, f64),
    /// Invoke `block` with `args` now, on the caller's thread, then finish the
    /// call with [`Photos::block_returned`] for `token`.
    CallBlock { block: u64, args: [u64; 3], token: u64 },
    /// A `CGRect`, returned in d0 to d3.
    Rect([f64; 4]),
    /// Call the blocks [`simulator_metal::Metal::next_block`] yields, on the
    /// caller's thread, then return `value`.
    CallPending { value: u64 },
}

/// The argument register that holds a block the call keeps, which the caller
/// copies before the services see it.
pub fn block_argument(selector: &[u8]) -> Option<usize> {
    if let Some(index) = simulator_urlsession::block_argument(selector) {
        return Some(index);
    }
    if let Some(index) = simulator_photos::block_argument(selector) {
        return Some(index);
    }
    if let Some(index) = simulator_metal::block_argument(selector) {
        return Some(index);
    }
    if let Some(index) = simulator_webview::block_argument(selector) {
        return Some(index);
    }
    Some(match selector {
        b"getNotificationSettingsWithCompletionHandler:"
        | b"getPendingNotificationRequestsWithCompletionHandler:"
        | b"getDeliveredNotificationsWithCompletionHandler:"
        | b"getNotificationCategoriesWithCompletionHandler:"
        | b"requestRecordPermission:"
        | b"requestAuthorization:"
        | b"requestFullAccessToEventsWithCompletion:"
        | b"requestWriteOnlyAccessToEventsWithCompletion:"
        | b"requestFullAccessToRemindersWithCompletion:" => 2,
        b"requestAuthorizationWithOptions:completionHandler:"
        | b"addNotificationRequest:withCompletionHandler:"
        | b"setBadgeCount:withCompletionHandler:"
        | b"requestAccessForMediaType:completionHandler:"
        | b"requestAuthorizationForAccessLevel:handler:"
        | b"requestAccessForEntityType:completionHandler:"
        | b"requestAccessToEntityType:completion:" => 3,
        _ => return None,
    })
}

/// The `UIApplication` selectors [`Services::application_message`] handles.
pub fn is_application_selector(selector: &[u8]) -> bool {
    matches!(
        selector,
        b"registerForRemoteNotifications"
            | b"unregisterForRemoteNotifications"
            | b"isRegisteredForRemoteNotifications"
            | b"applicationIconBadgeNumber"
            | b"setApplicationIconBadgeNumber:"
    )
}

fn new_instance(class: SyntheticClass) -> Option<ServiceObject> {
    Some(match class {
        SyntheticClass::UnNotificationContent => ServiceObject::Content(Content {
            // UNNotificationInterruptionLevelActive.
            interruption_level: 1,
            ..Content::default()
        }),
        SyntheticClass::ClLocationManager => ServiceObject::LocationManager { delegate: 0 },
        SyntheticClass::ClLocation => {
            ServiceObject::Location(LocationValue::new(Fix::default(), 0.0))
        }
        SyntheticClass::NsDate => ServiceObject::Date {
            unix: simulator_location::CLOCK_START_UNIX,
        },
        // `init` keeps this random UUID; the other initializers replace it.
        SyntheticClass::NsUuid => ServiceObject::Uuid(simulator_uuid::random()),
        SyntheticClass::CnContactStore => ServiceObject::ContactStore,
        SyntheticClass::EkEventStore => ServiceObject::EventStore,
        _ => {
            return simulator_urlsession::new_instance(class)
                .or_else(|| simulator_photos::new_instance(class).map(ServiceObject::Photo))
                .or_else(|| simulator_metal::new_instance(class).map(ServiceObject::Metal))
                .or_else(|| simulator_webview::new_instance(class).map(ServiceObject::Web))
                .or_else(|| simulator_foundation_more::new_instance(class).map(ServiceObject::More));
        }
    })
}

/// Whether an `objc_alloc` instance is released like other objects rather
/// than living as long as the app.
pub fn is_counted(object: &ServiceObject) -> bool {
    matches!(object, ServiceObject::Photo(PhotoObject::Image { .. }))
}

/// The new instance for `objc_alloc` of a service class.
pub fn alloc_instance(class: SyntheticClass) -> Option<ServiceObject> {
    new_instance(class)
}

fn media_service(guest: &dyn ServicesGuest, media: u64) -> Result<Service, String> {
    match guest.string_bytes(media).as_deref() {
        Some(b"vide") => Ok(Service::Camera),
        Some(b"soun") => Ok(Service::Microphone),
        other => Err(format!(
            "Guest raised NSInvalidArgumentException: Invalid media type {:?} for AVCaptureDevice authorization.",
            other.map(String::from_utf8_lossy)
        )),
    }
}

fn event_service(entity: u64) -> Service {
    if entity == 1 {
        Service::Reminders
    } else {
        Service::Calendars
    }
}

fn identifiers(guest: &dyn ServicesGuest, array: u64) -> Vec<Vec<u8>> {
    guest
        .array_items(array)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| guest.string_bytes(item))
        .collect()
}

/// Whether a service object answers `selector`.
fn responds(object: &ServiceObject, selector: u64, guest: &dyn ServicesGuest) -> bool {
    let Some(name) = guest.selector_name(selector) else {
        return false;
    };
    block_argument(&name).is_some()
        || matches!(
            (object, name.as_slice()),
            (
                ServiceObject::NotificationCenter,
                b"setDelegate:" | b"delegate"
            ) | (
                ServiceObject::LocationManager { .. },
                b"authorizationStatus"
                    | b"accuracyAuthorization"
                    | b"requestWhenInUseAuthorization"
                    | b"requestAlwaysAuthorization"
                    | b"requestLocation"
                    | b"startUpdatingLocation"
                    | b"stopUpdatingLocation"
                    | b"startMonitoringSignificantLocationChanges"
                    | b"stopMonitoringSignificantLocationChanges"
                    | b"location"
            ) | (
                ServiceObject::Location(_),
                b"coordinate" | b"timestamp" | b"distanceFromLocation:" | b"sourceInformation"
            ) | (ServiceObject::AppNotification { .. }, b"name" | b"object" | b"userInfo")
              | (ServiceObject::LocationSource, b"isSimulatedBySoftware") | (ServiceObject::AudioSession, b"recordPermission")
        )
}

/// A stable device token for the app: 32 bytes derived from its bundle
/// identifier.
fn device_token(bundle_identifier: &str) -> [u8; 32] {
    let mut state: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bundle_identifier.bytes() {
        state = (state ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let mut token = [0; 32];
    for chunk in token.chunks_mut(8) {
        state ^= state >> 33;
        state = state.wrapping_mul(0xff51_afd7_ed55_8ccd);
        state ^= state >> 33;
        chunk.copy_from_slice(&state.to_be_bytes());
    }
    token
}

/// A compact JSON-like rendering of a payload for the log.
fn plist_summary(value: &plist::Value) -> String {
    match value {
        plist::Value::Dictionary(entries) => format!(
            "{{{}}}",
            entries
                .iter()
                .map(|(key, value)| format!("{key:?}: {}", plist_summary(value)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        plist::Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(plist_summary)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        plist::Value::String(text) => format!("{text:?}"),
        plist::Value::Boolean(value) => value.to_string(),
        plist::Value::Integer(value) => value.to_string(),
        plist::Value::Real(value) => value.to_string(),
        _ => "…".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeGuest {
        objects: BTreeMap<u64, ServiceObject>,
        strings: BTreeMap<u64, Vec<u8>>,
        numbers: BTreeMap<u64, i64>,
        arrays: BTreeMap<u64, Vec<u64>>,
        plists: BTreeMap<u64, plist::Value>,
        next: u64,
    }

    impl FakeGuest {
        fn id(&mut self) -> u64 {
            self.next += 16;
            0x1000 + self.next
        }
    }

    impl ServicesGuest for FakeGuest {
        fn url_text(&self, _object: u64) -> Option<Vec<u8>> {
            None
        }
        fn url(&mut self, text: &[u8]) -> Result<u64, String> {
            self.string(text)
        }
        fn data_bytes(&self, _object: u64) -> Option<Vec<u8>> {
            None
        }
        fn string(&mut self, bytes: &[u8]) -> Result<u64, String> {
            let id = self.id();
            self.strings.insert(id, bytes.to_vec());
            Ok(id)
        }
        fn string_bytes(&self, object: u64) -> Option<Vec<u8>> {
            self.strings.get(&object).cloned()
        }
        fn selector_name(&self, selector: u64) -> Option<Vec<u8>> {
            self.strings.get(&selector).cloned()
        }
        fn number(&mut self, value: i64) -> Result<u64, String> {
            let id = self.id();
            self.numbers.insert(id, value);
            Ok(id)
        }
        fn number_value(&self, object: u64) -> Option<i64> {
            self.numbers.get(&object).copied()
        }
        fn array(&mut self, items: Vec<u64>) -> Result<u64, String> {
            let id = self.id();
            self.arrays.insert(id, items);
            Ok(id)
        }
        fn array_items(&self, object: u64) -> Option<Vec<u64>> {
            self.arrays.get(&object).cloned()
        }
        fn plist(&self, object: u64) -> Option<plist::Value> {
            self.plists.get(&object).cloned()
        }
        fn plist_object(&mut self, value: &plist::Value) -> Result<u64, String> {
            let id = self.id();
            self.plists.insert(id, value.clone());
            Ok(id)
        }
        fn data(&mut self, bytes: &[u8]) -> Result<u64, String> {
            self.string(bytes)
        }
        fn alloc(&mut self, object: ServiceObject) -> Result<u64, String> {
            let id = self.id();
            self.objects.insert(id, object);
            Ok(id)
        }
        fn object(&self, address: u64) -> Option<&ServiceObject> {
            self.objects.get(&address)
        }
        fn object_mut(&mut self, address: u64) -> Option<&mut ServiceObject> {
            self.objects.get_mut(&address)
        }
        fn host_block(&mut self) -> Result<u64, String> {
            Ok(self.id())
        }
    }

    fn args(x: &[u64], d0: f64, now: u64) -> Args {
        let mut registers = [0; 8];
        registers[..x.len()].copy_from_slice(x);
        let mut d = [0.0; 8];
        d[0] = d0;
        Args {
            x: registers,
            d0,
            d,
            now,
        }
    }

    fn services(container: &mut Container, script: ServiceScript) -> Services {
        let entitlements: plist::Dictionary = [(
            "aps-environment".to_owned(),
            plist::Value::from("development"),
        )]
        .into_iter()
        .collect();
        Services::new(
            None,
            Some(&entitlements),
            "dev.ycode.test",
            false,
            script,
            container,
        )
        .unwrap()
    }

    fn value(reply: Option<Reply>) -> u64 {
        match reply {
            Some(Reply::Value(value)) => value,
            other => panic!("unexpected reply {other:?}"),
        }
    }

    #[test]
    fn schedules_presents_and_taps_a_local_notification() {
        let mut container = Container::new();
        let script = ServiceScript {
            taps: vec!["soon".into()],
            ..ServiceScript::default()
        };
        let mut services = services(&mut container, script);
        let mut guest = FakeGuest::default();
        let class = SyntheticClass::UnUserNotificationCenter;
        let center = value(
            services
                .class_message(
                    class,
                    b"currentNotificationCenter",
                    &args(&[], 0.0, 0),
                    &mut guest,
                    &mut container,
                )
                .unwrap(),
        );
        let delegate = 0xdead_0000;
        services
            .instance_message(
                center,
                b"setDelegate:",
                &args(&[center, 0, delegate], 0.0, 0),
                &mut guest,
                &mut container,
            )
            .unwrap();
        services
            .instance_message(
                center,
                b"requestAuthorizationWithOptions:completionHandler:",
                &args(&[center, 0, 7, 0xb10c], 0.0, 0),
                &mut guest,
                &mut container,
            )
            .unwrap();
        assert_eq!(
            services.next_call(0, false, &mut guest, &mut container).unwrap(),
            Some(Call::Block {
                block: 0xb10c,
                args: [1, 0, 0]
            })
        );
        let content = value(
            services
                .class_message(
                    SyntheticClass::UnNotificationContent,
                    b"new",
                    &args(&[], 0.0, 0),
                    &mut guest,
                    &mut container,
                )
                .unwrap(),
        );
        let title = guest.string(b"Hello").unwrap();
        services
            .instance_message(
                content,
                b"setTitle:",
                &args(&[content, 0, title], 0.0, 0),
                &mut guest,
                &mut container,
            )
            .unwrap();
        let badge = guest.number(3).unwrap();
        services
            .instance_message(
                content,
                b"setBadge:",
                &args(&[content, 0, badge], 0.0, 0),
                &mut guest,
                &mut container,
            )
            .unwrap();
        let trigger = value(
            services
                .class_message(
                    SyntheticClass::UnTimeIntervalNotificationTrigger,
                    b"triggerWithTimeInterval:repeats:",
                    &args(&[0, 0, 0], 2.0, 0),
                    &mut guest,
                    &mut container,
                )
                .unwrap(),
        );
        let identifier = guest.string(b"soon").unwrap();
        let request = value(
            services
                .class_message(
                    SyntheticClass::UnNotificationRequest,
                    b"requestWithIdentifier:content:trigger:",
                    &args(&[0, 0, identifier, content, trigger], 0.0, 0),
                    &mut guest,
                    &mut container,
                )
                .unwrap(),
        );
        services
            .instance_message(
                center,
                b"addNotificationRequest:withCompletionHandler:",
                &args(&[center, 0, request, 0], 0.0, 1_000),
                &mut guest,
                &mut container,
            )
            .unwrap();
        assert_eq!(services.next_deadline(0), Some(2_000_001_000));
        assert!(!services.has_work(2_000_000_999, false));
        assert_eq!(services.next_call(1_000, false, &mut guest, &mut container).unwrap(), None);
        let Some(Call::Message {
            receiver,
            candidates,
            ..
        }) = services
            .next_call(2_000_001_000, false, &mut guest, &mut container)
            .unwrap()
        else {
            panic!("expected the delegate to hear about the notification");
        };
        assert_eq!(receiver, delegate);
        let (selector, arguments) = &candidates[0];
        assert_eq!(
            *selector,
            b"userNotificationCenter:willPresentNotification:withCompletionHandler:"
        );
        assert!(services.pending.is_empty());
        // Present as a banner with the badge; the scripted tap follows.
        services
            .host_block_invoked(arguments[2], PRESENT_BANNER | PRESENT_BADGE, &mut guest)
            .unwrap();
        assert_eq!(services.badge, 3);
        assert_eq!(display().badge, 3);
        assert_eq!(
            services
                .next_call(2_000_001_000, false, &mut guest, &mut container)
                .unwrap(),
            None
        );
        assert_eq!(services.next_deadline(0), Some(2_500_001_000));
        let Some(Call::Message { candidates, .. }) = services
            .next_call(2_500_001_000, false, &mut guest, &mut container)
            .unwrap()
        else {
            panic!("expected the tap");
        };
        assert_eq!(
            candidates[0].0,
            b"userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:"
        );
        let response = candidates[0].1[1];
        let action = value(
            services
                .instance_message(
                    response,
                    b"actionIdentifier",
                    &args(&[response], 0.0, 0),
                    &mut guest,
                    &mut container,
                )
                .unwrap(),
        );
        assert_eq!(guest.string_bytes(action).unwrap(), DEFAULT_ACTION);
        // Tapping removed it from the delivered list.
        assert!(services.delivered.is_empty());
    }

    #[test]
    fn denied_notifications_fail_to_schedule() {
        let mut container = Container::new();
        let mut services = services(&mut container, ServiceScript::default());
        services.privacy = Privacy::new(
            None,
            simulator_privacy::Policy::parse(
                "notifications=deny",
                simulator_privacy::Answer::Allow,
            )
            .unwrap(),
            &[],
            &mut container,
        );
        let mut guest = FakeGuest::default();
        let center = services.center(&mut guest).unwrap();
        services
            .instance_message(
                center,
                b"requestAuthorizationWithOptions:completionHandler:",
                &args(&[center, 0, 7, 0xb10c], 0.0, 0),
                &mut guest,
                &mut container,
            )
            .unwrap();
        assert_eq!(
            services.next_call(0, false, &mut guest, &mut container).unwrap(),
            Some(Call::Block {
                block: 0xb10c,
                args: [0, 0, 0]
            })
        );
        let content = guest
            .alloc(ServiceObject::Content(Content::default()))
            .unwrap();
        let identifier = guest.string(b"x").unwrap();
        let request = guest
            .alloc(ServiceObject::Request {
                identifier: b"x".to_vec(),
                content,
                trigger: 0,
            })
            .unwrap();
        let _ = identifier;
        services
            .instance_message(
                center,
                b"addNotificationRequest:withCompletionHandler:",
                &args(&[center, 0, request, 0xb10d], 0.0, 0),
                &mut guest,
                &mut container,
            )
            .unwrap();
        let Some(Call::Block {
            args: [error, ..], ..
        }) = services.next_call(0, false, &mut guest, &mut container).unwrap()
        else {
            panic!("expected the completion handler");
        };
        assert!(matches!(
            guest.object(error),
            Some(ServiceObject::Error { code: 1, .. })
        ));
        assert!(services.pending.is_empty());
    }

    #[test]
    fn location_managers_hear_about_authorization() {
        let mut container = Container::new();
        let mut services = services(&mut container, ServiceScript::default());
        let mut guest = FakeGuest::default();
        let manager = value(
            services
                .class_message(
                    SyntheticClass::ClLocationManager,
                    b"new",
                    &args(&[], 0.0, 0),
                    &mut guest,
                    &mut container,
                )
                .unwrap(),
        );
        services
            .instance_message(
                manager,
                b"setDelegate:",
                &args(&[manager, 0, 0xde1e], 0.0, 0),
                &mut guest,
                &mut container,
            )
            .unwrap();
        let first = services.next_call(0, false, &mut guest, &mut container).unwrap().unwrap();
        let Call::Message { receiver, .. } = &first else {
            panic!("expected a delegate message");
        };
        assert_eq!(services.receiver(*receiver, 1, 2, &guest), 0xde1e);
        // A missing usage description: iOS logs and ignores the request.
        services
            .instance_message(
                manager,
                b"requestWhenInUseAuthorization",
                &args(&[manager], 0.0, 0),
                &mut guest,
                &mut container,
            )
            .unwrap();
        assert_eq!(services.next_call(0, false, &mut guest, &mut container).unwrap(), None);
    }

    #[test]
    fn registers_for_remote_notifications_and_delivers_pushes() {
        let mut container = Container::new();
        let payload = parse_payload(
            r#"{"Simulator Target Bundle": "x", "aps": {"alert": {"title": "Hi", "body": "There"}, "badge": 2, "content-available": 1}, "probe": "p"}"#,
        )
        .unwrap();
        assert!(!payload.contains_key("Simulator Target Bundle"));
        let script = ServiceScript {
            pushes: VecDeque::from([payload]),
            ..ServiceScript::default()
        };
        let mut services = services(&mut container, script);
        let mut guest = FakeGuest::default();
        services
            .application_message(
                b"registerForRemoteNotifications",
                &args(&[], 0.0, 0),
                &mut guest,
            )
            .unwrap();
        let Some(Call::Message {
            receiver,
            candidates,
            ..
        }) = services.next_call(0, false, &mut guest, &mut container).unwrap()
        else {
            panic!("expected the device token");
        };
        assert_eq!(receiver, APP_DELEGATE);
        assert_eq!(guest.string_bytes(candidates[0].1[1]).unwrap().len(), 32);
        assert!(services.has_work(0, true));
        assert_eq!(services.next_call(0, false, &mut guest, &mut container).unwrap(), None);
        let Some(Call::Message { candidates, .. }) =
            services.next_call(0, true, &mut guest, &mut container).unwrap()
        else {
            panic!("expected the background delivery");
        };
        assert_eq!(
            candidates[0].0,
            b"application:didReceiveRemoteNotification:fetchCompletionHandler:"
        );
        // No delegate: the visible part isn't shown in the foreground.
        assert_eq!(services.next_call(0, true, &mut guest, &mut container).unwrap(), None);
        assert!(parse_payload("[]").is_err());
        assert!(parse_payload(r#"{"probe": 1}"#).is_err());
    }

    #[test]
    fn device_tokens_are_stable_per_app() {
        assert_eq!(device_token("a"), device_token("a"));
        assert_ne!(device_token("a"), device_token("b"));
    }
}
