//! Named, persistent simulated devices, like the iOS Simulator's devices that
//! `xcrun simctl create`, `list`, `erase`, `delete`, `install`, `launch`, and
//! friends manage.
//!
//! # Where devices live
//!
//! Devices live in Ycode's data folder (`Devices`, see
//! [`crate::flutter_install::data_dir`]), or in `YCODE_DEVICES_DIR`. Each device
//! is a folder named after its UUID, so renaming a device moves nothing:
//!
//! ```text
//! Devices/
//!   .lock                         held while a command changes any device
//!   <UUID>/
//!     device.json                 name, profile, settings, installed apps
//!     Bundles/<bundle-id>/X.app   copies of the apps `ycode device install` installed
//!     Containers/<bundle-id>/     each app's data container (Documents, Library,
//!                                 tmp, and `.ycode` with the keychain,
//!                                 privacy answers, and vendor identifier)
//!     Keychains/<bundle-id>.plist the keychain of an uninstalled app, which iOS
//!                                 keeps until the device is erased
//!     Sessions/<pid>.lock|.json   apps running now; the process holds the lock
//! ```
//!
//! An app's container is the folder `YCODE_APP_CONTAINER` would name, so user
//! defaults, files, the keychain, privacy decisions, and the vendor identifier
//! persist per app and per device, as on iOS.
//!
//! # Using a device
//!
//! `--device <name>` (or `YCODE_DEVICE`) on `ycode simulate`, `ycode preview`,
//! `ycode flutter run`, and `ycode flutter device` calls [`activate`] before
//! anything reads the environment. It selects the device's profile and
//! settings, by setting the `YCODE_*` variables the simulator reads unless they
//! are already set, and the app's container in the device ([`launch_container`]).
//! An app run on a device that isn't installed on it yet is recorded as
//! installed from where it was built, as `flutter run` installs an app on a
//! device.

use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{
    simulator,
    simulator_container::PRIVATE_DIR,
    simulator_device::DeviceProfile,
    simulator_keychain::KEYCHAIN_FILE,
    simulator_settings::GuestSettings,
};

pub const USAGE: &str = "Usage: ycode device create <name> [--profile <profile>]
       ycode device list [--json]
       ycode device profiles
       ycode device rename <device> <new-name>
       ycode device clone <device> <new-name>
       ycode device erase <device> [--keep-apps]
       ycode device delete <device>
       ycode device set <device> <key>=<value>...   (an empty value resets the key)
       ycode device status-bar <device> override --<key> <value>... | clear | list
       ycode device install <device> <app-bundle>
       ycode device uninstall <device> <bundle-id>
       ycode device apps <device>
       ycode device container <device> <bundle-id>
       ycode device launch <device> <bundle-id> [--headless] [--screenshot <png-path>] [-- <app-arguments>...]
       ycode device terminate <device> <bundle-id>
       ycode device shutdown <device>

    <device> is a device's name or UUID. Other commands take --device <device>
    or YCODE_DEVICE: ycode simulate, ycode preview, ycode flutter run, and
    flutter run -d ycode-<name> after ycode flutter setup-device.";

const MANIFEST: &str = "device.json";
const FORMAT: u64 = 1;
const MAX_NAME_CHARS: usize = 64;
const BUNDLES: &str = "Bundles";
const CONTAINERS: &str = "Containers";
const KEYCHAINS: &str = "Keychains";
const SESSIONS: &str = "Sessions";

/// Device settings and the variables that carry them to the simulator. The
/// first nine are [`GuestSettings`] keys.
pub const SETTINGS: [(&str, &str); 14] = [
    ("appearance", "YCODE_APPEARANCE"),
    ("content-size", "YCODE_CONTENT_SIZE"),
    ("increase-contrast", "YCODE_INCREASE_CONTRAST"),
    ("bold-text", "YCODE_BOLD_TEXT"),
    ("reduce-motion", "YCODE_REDUCE_MOTION"),
    ("languages", "YCODE_LANGUAGES"),
    ("locale", "YCODE_LOCALE"),
    ("region", "YCODE_REGION"),
    ("time-zone", "YCODE_TIME_ZONE"),
    ("location", "YCODE_LOCATION"),
    ("permissions", "YCODE_PERMISSIONS"),
    ("photos", "YCODE_PHOTOS"),
    ("network", "YCODE_NETWORK"),
    ("status-bar", "YCODE_STATUS_BAR"),
];
const GUEST_SETTINGS: usize = 9;

/// A named simulated device.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub uuid: String,
    pub name: String,
    pub profile: DeviceProfile,
    /// Seconds since 1970.
    pub created: u64,
    pub settings: BTreeMap<String, String>,
    /// In installation order.
    pub apps: Vec<InstalledApp>,
}

/// An app installed on a device.
#[derive(Clone, Debug, PartialEq)]
pub struct InstalledApp {
    pub bundle_id: String,
    pub name: String,
    pub version: String,
    /// The app bundle: relative to the device folder when Ycode copied it
    /// there (`ycode device install`), else the absolute path it was run from.
    pub bundle: PathBuf,
}

impl InstalledApp {
    /// Whether the device holds its own copy of the bundle.
    pub fn copied(&self) -> bool {
        self.bundle.is_relative()
    }
}

/// A running app on a device.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    pub pid: u32,
    pub bundle_id: String,
}

impl Device {
    fn new(name: String, profile: DeviceProfile) -> Self {
        Self {
            uuid: crate::simulator_uuid::format(&crate::simulator_uuid::random()),
            name,
            profile,
            created: now(),
            settings: BTreeMap::new(),
            apps: Vec::new(),
        }
    }

    pub fn app(&self, bundle_id: &str) -> Option<&InstalledApp> {
        self.apps.iter().find(|app| app.bundle_id == bundle_id)
    }

    fn to_json(&self) -> serde_json::Value {
        let apps: Vec<_> = self
            .apps
            .iter()
            .map(|app| {
                serde_json::json!({
                    "bundleIdentifier": app.bundle_id,
                    "name": app.name,
                    "version": app.version,
                    "bundle": path_text(&app.bundle),
                    "copied": app.copied(),
                })
            })
            .collect();
        serde_json::json!({
            "format": FORMAT,
            "uuid": self.uuid,
            "name": self.name,
            "profile": self.profile.option(),
            "created": self.created,
            "settings": self.settings,
            "apps": apps,
        })
    }

    fn from_json(value: &serde_json::Value) -> Result<Self, String> {
        let text = |key: &str| {
            value[key]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("missing {key:?}"))
        };
        if value["format"].as_u64() != Some(FORMAT) {
            return Err("unknown format".into());
        }
        let profile = text("profile")?;
        let profile = DeviceProfile::from_option(&profile)
            .ok_or_else(|| format!("unknown profile {profile:?}"))?;
        let settings = value["settings"]
            .as_object()
            .map(|map| {
                map.iter()
                    .filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned())))
                    .collect()
            })
            .unwrap_or_default();
        let apps = value["apps"]
            .as_array()
            .map(|apps| {
                apps.iter()
                    .filter_map(|app| {
                        let field = |key: &str| app[key].as_str().map(str::to_owned);
                        let bundle_id = field("bundleIdentifier").filter(|id| valid_bundle_id(id))?;
                        Some(InstalledApp {
                            name: field("name").unwrap_or_else(|| bundle_id.clone()),
                            version: field("version").unwrap_or_default(),
                            bundle: PathBuf::from(field("bundle")?),
                            bundle_id,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self {
            uuid: text("uuid")?,
            name: text("name")?,
            profile,
            created: value["created"].as_u64().unwrap_or(0),
            settings,
            apps,
        })
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

/// A path as JSON text, with `/` separators for relative paths so a device
/// folder moves between hosts.
fn path_text(path: &Path) -> String {
    if path.is_relative() {
        path.components()
            .map(|part| part.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/")
    } else {
        path.to_string_lossy().into_owned()
    }
}

/// Checks a device name: 1 to 64 characters of letters, digits, spaces, and
/// `-_.'()+`, not starting with `-` (it would read as an option).
pub fn validate_name(name: &str) -> Result<(), String> {
    let count = name.chars().count();
    if name.trim() != name || count == 0 || count > MAX_NAME_CHARS {
        return Err(format!(
            "A device name has 1 to {MAX_NAME_CHARS} characters, without spaces at either end."
        ));
    }
    if name.starts_with('-')
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || " -_.'()+".contains(c))
    {
        return Err(format!(
            "Device name {name:?} may use letters, digits, spaces, and -_.'()+, and may not start with -."
        ));
    }
    Ok(())
}

/// Whether `id` is a bundle identifier (letters, digits, `-`, and `.`), which
/// is also safe as a folder name.
pub fn valid_bundle_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && !id.starts_with('.')
        && !id.contains("..")
        && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

/// Checks a setting, returning the value to store: GPX files and photo
/// folders become absolute paths.
pub fn validate_setting(key: &str, value: &str) -> Result<String, String> {
    let Some(index) = SETTINGS.iter().position(|(name, _)| *name == key) else {
        let names: Vec<_> = SETTINGS.iter().map(|(name, _)| *name).collect();
        return Err(format!("Unknown setting {key:?}. Use one of: {}.", names.join(", ")));
    };
    let value = value.trim();
    if index < GUEST_SETTINGS {
        if value.contains(';') {
            return Err(format!("The {key} setting may not contain ';'."));
        }
        GuestSettings::default().apply_spec(&format!("{key}={value}"))?;
        return Ok(value.to_owned());
    }
    match key {
        "location" => {
            let (file, speed) = value.split_once('@').unwrap_or((value, ""));
            let value = match crate::flutter_run::canonical(file) {
                Ok(path) if path.is_file() => {
                    let path = path.to_string_lossy().into_owned();
                    if speed.is_empty() { path } else { format!("{path}@{speed}") }
                }
                _ => value.to_owned(),
            };
            crate::simulator_location::Scenario::parse(&value)?;
            Ok(value)
        }
        "permissions" => {
            crate::simulator_privacy::Policy::parse(value, crate::simulator_privacy::Answer::Allow)?;
            Ok(value.to_owned())
        }
        "photos" => {
            if value.eq_ignore_ascii_case("none") || value.eq_ignore_ascii_case("samples") {
                return Ok(value.to_ascii_lowercase());
            }
            let folder = crate::flutter_run::canonical(value)
                .ok()
                .filter(|path| path.is_dir())
                .ok_or_else(|| format!("photos must be none, samples, or a folder of images; {value:?} is not a folder."))?;
            Ok(folder.to_string_lossy().into_owned())
        }
        "status-bar" => Ok(crate::simulator_status_bar::Overrides::parse(value)?.to_spec()),
        "network" => match value.to_ascii_lowercase().as_str() {
            "online" | "on" => Ok("online".into()),
            "offline" | "off" => Ok("offline".into()),
            _ => Err("network must be online or offline.".into()),
        },
        _ => unreachable!(),
    }
}

/// The devices folder.
pub struct Store {
    root: PathBuf,
}

/// Holds the store's lock until dropped.
struct StoreLock(#[allow(dead_code)] fs::File);

impl Store {
    /// The devices in `YCODE_DEVICES_DIR`, else in Ycode's data folder.
    pub fn open() -> Result<Self, String> {
        if let Some(dir) = env::var_os("YCODE_DEVICES_DIR").filter(|dir| !dir.is_empty()) {
            return Ok(Self::new(PathBuf::from(dir)));
        }
        crate::flutter_install::data_dir()
            .map(|dir| Self::new(dir.join("Devices")))
            .ok_or_else(|| "Could not find Ycode's data folder; set YCODE_DEVICES_DIR.".into())
    }

    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    /// Waits for other Ycode processes that change devices, so changes don't
    /// overwrite each other.
    fn lock(&self) -> Result<StoreLock, String> {
        fs::create_dir_all(&self.root)
            .map_err(|error| format!("Could not create {}: {error}", self.root.display()))?;
        let path = self.root.join(".lock");
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
        file.lock()
            .map_err(|error| format!("Could not lock {}: {error}", path.display()))?;
        Ok(StoreLock(file))
    }

    pub fn device_dir(&self, device: &Device) -> PathBuf {
        self.root.join(&device.uuid)
    }

    /// Every device, oldest first. Folders without a readable manifest (such
    /// as a device being created) are skipped.
    pub fn list(&self) -> Result<Vec<Device>, String> {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("Could not read {}: {error}", self.root.display())),
        };
        let mut devices = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path().join(MANIFEST);
            let Ok(text) = fs::read_to_string(&path) else { continue };
            match serde_json::from_str(&text)
                .map_err(|error| error.to_string())
                .and_then(|json| Device::from_json(&json))
            {
                Ok(device) if entry.file_name() == device.uuid.as_str() => devices.push(device),
                Ok(_) => eprintln!("Skipping {}: its UUID doesn't match its folder.", path.display()),
                Err(error) => eprintln!("Skipping {}: {error}.", path.display()),
            }
        }
        devices.sort_by(|a, b| (a.created, &a.name).cmp(&(b.created, &b.name)));
        Ok(devices)
    }

    /// The device with this UUID or (ignoring case) name.
    pub fn find(&self, key: &str) -> Result<Device, String> {
        let devices = self.list()?;
        find_in(&devices, key).cloned()
    }

    fn save(&self, device: &Device) -> Result<(), String> {
        let dir = self.device_dir(device);
        fs::create_dir_all(&dir).map_err(|error| format!("Could not create {}: {error}", dir.display()))?;
        let mut text = serde_json::to_string_pretty(&device.to_json()).map_err(|error| error.to_string())?;
        text.push('\n');
        // Write a new file and move it over the old one, so a reader never
        // sees half a manifest.
        let path = dir.join(MANIFEST);
        let temporary = dir.join(format!("{MANIFEST}.{}.tmp", std::process::id()));
        fs::write(&temporary, text)
            .and_then(|()| fs::rename(&temporary, &path))
            .map_err(|error| {
                let _ = fs::remove_file(&temporary);
                format!("Could not write {}: {error}", path.display())
            })
    }

    /// Loads a device under the lock, changes it, and saves it.
    fn modify<T>(
        &self,
        key: &str,
        change: impl FnOnce(&mut Device, &Path) -> Result<T, String>,
    ) -> Result<(Device, T), String> {
        let _lock = self.lock()?;
        let mut device = self.find(key)?;
        let dir = self.device_dir(&device);
        let result = change(&mut device, &dir)?;
        self.save(&device)?;
        Ok((device, result))
    }

    fn check_new_name(&self, name: &str, except: Option<&str>) -> Result<(), String> {
        validate_name(name)?;
        let taken = self.list()?.into_iter().any(|device| {
            Some(device.uuid.as_str()) != except
                && (device.name.to_lowercase() == name.to_lowercase() || device.uuid.eq_ignore_ascii_case(name))
        });
        if taken {
            return Err(format!("A device named {name:?} already exists."));
        }
        Ok(())
    }

    pub fn create(&self, name: &str, profile: DeviceProfile) -> Result<Device, String> {
        let _lock = self.lock()?;
        self.check_new_name(name, None)?;
        let device = Device::new(name.to_owned(), profile);
        self.save(&device)?;
        Ok(device)
    }

    /// A new device with the profile, settings, apps, and data of `key`.
    pub fn clone_device(&self, key: &str, name: &str) -> Result<Device, String> {
        let _lock = self.lock()?;
        let source = self.find(key)?;
        self.check_new_name(name, None)?;
        let mut device = Device::new(name.to_owned(), source.profile);
        device.settings = source.settings.clone();
        device.apps = source.apps.clone();
        let from = self.device_dir(&source);
        let to = self.device_dir(&device);
        for part in [BUNDLES, CONTAINERS, KEYCHAINS] {
            if from.join(part).is_dir() {
                copy_dir(&from.join(part), &to.join(part)).inspect_err(|_| {
                    let _ = fs::remove_dir_all(&to);
                })?;
            }
        }
        self.save(&device)?;
        Ok(device)
    }

    pub fn rename(&self, key: &str, name: &str) -> Result<Device, String> {
        let _lock = self.lock()?;
        let mut device = self.find(key)?;
        self.check_new_name(name, Some(&device.uuid))?;
        device.name = name.to_owned();
        self.save(&device)?;
        Ok(device)
    }

    pub fn delete(&self, key: &str) -> Result<Device, String> {
        let _lock = self.lock()?;
        let device = self.find(key)?;
        self.refuse_if_running(&device, None)?;
        let dir = self.device_dir(&device);
        // Remove the manifest first: a half-deleted folder is then ignored.
        fs::remove_file(dir.join(MANIFEST))
            .and_then(|()| fs::remove_dir_all(&dir))
            .map_err(|error| format!("Could not delete {}: {error}", dir.display()))?;
        Ok(device)
    }

    /// Erases the device's content and settings, as Device ▸ Erase All
    /// Content and Settings does: apps, their data and keychains, and
    /// settings. With `keep_apps`, installed apps stay, with empty containers.
    pub fn erase(&self, key: &str, keep_apps: bool) -> Result<Device, String> {
        let _lock = self.lock()?;
        let mut device = self.find(key)?;
        self.refuse_if_running(&device, None)?;
        let dir = self.device_dir(&device);
        let mut parts = vec![CONTAINERS, KEYCHAINS];
        if !keep_apps {
            parts.push(BUNDLES);
            device.apps.clear();
        }
        for part in parts {
            remove_dir(&dir.join(part))?;
        }
        device.settings.clear();
        self.save(&device)?;
        Ok(device)
    }

    /// Sets `key=value` settings; an empty value removes the setting.
    pub fn set(&self, key: &str, pairs: &[(String, String)]) -> Result<Device, String> {
        let checked = pairs
            .iter()
            .map(|(name, value)| {
                if value.trim().is_empty() {
                    if SETTINGS.iter().any(|(key, _)| key == name) {
                        Ok((name.clone(), None))
                    } else {
                        validate_setting(name, "").map(|_| (name.clone(), None))
                    }
                } else {
                    validate_setting(name, value).map(|value| (name.clone(), Some(value)))
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        self.modify(key, |device, _| {
            for (name, value) in checked {
                match value {
                    Some(value) => device.settings.insert(name, value),
                    None => device.settings.remove(&name),
                };
            }
            Ok(())
        })
        .map(|(device, ())| device)
    }

    /// Installs a copy of the app bundle at `app` on the device, replacing an
    /// earlier version and keeping its data, as installing an update does.
    pub fn install(&self, key: &str, app: &Path) -> Result<(Device, InstalledApp), String> {
        let info = BundleInfo::read(app)?;
        self.modify(key, |device, dir| {
            let bundles = dir.join(BUNDLES);
            let target_dir = bundles.join(&info.bundle_id);
            let file_name = app.file_name().map_or_else(|| OsString::from("App.app"), OsString::from);
            let staging = bundles.join(format!(".{}.{}.tmp", info.bundle_id, std::process::id()));
            remove_dir(&staging)?;
            copy_dir(app, &staging.join(&file_name)).inspect_err(|_| {
                let _ = fs::remove_dir_all(&staging);
            })?;
            remove_dir(&target_dir)?;
            fs::rename(&staging, &target_dir)
                .map_err(|error| format!("Could not install into {}: {error}", target_dir.display()))?;
            let relative = Path::new(BUNDLES).join(&info.bundle_id).join(&file_name);
            Ok(record_app(device, &info, relative))
        })
    }

    /// Records the app at `app` as installed from where it is, without
    /// copying it, as running a freshly built app on a device installs it.
    /// Replaces an earlier copy, keeping the app's data.
    pub fn register(&self, key: &str, app: &Path) -> Result<InstalledApp, String> {
        let info = BundleInfo::read(app)?;
        let app = crate::flutter_run::canonical(app)
            .map_err(|error| format!("Could not open {}: {error}", app.display()))?;
        let device = self.find(key)?;
        if device.app(&info.bundle_id).is_some_and(|installed| {
            installed.bundle == app && installed.name == info.name && installed.version == info.version
        }) {
            return Ok(device.app(&info.bundle_id).cloned().expect("found above"));
        }
        self.modify(key, |device, dir| {
            if device.app(&info.bundle_id).is_some_and(InstalledApp::copied) {
                remove_dir(&dir.join(BUNDLES).join(&info.bundle_id))?;
            }
            Ok(record_app(device, &info, app))
        })
        .map(|(_, app)| app)
    }

    /// Removes the app and its data. Its keychain items stay until the
    /// device is erased, as on iOS.
    pub fn uninstall(&self, key: &str, bundle_id: &str) -> Result<(Device, InstalledApp), String> {
        let _lock = self.lock()?;
        let mut device = self.find(key)?;
        let index = device
            .apps
            .iter()
            .position(|app| app.bundle_id == bundle_id)
            .ok_or_else(|| format!("{bundle_id} is not installed on {}.", device.name))?;
        self.refuse_if_running(&device, Some(bundle_id))?;
        let dir = self.device_dir(&device);
        let container = dir.join(CONTAINERS).join(bundle_id);
        let keychain = container.join(PRIVATE_DIR).join(KEYCHAIN_FILE);
        if keychain.is_file() {
            let kept = dir.join(KEYCHAINS);
            fs::create_dir_all(&kept)
                .and_then(|()| fs::rename(&keychain, kept.join(format!("{bundle_id}.plist"))))
                .map_err(|error| format!("Could not keep the keychain of {bundle_id}: {error}"))?;
        }
        remove_dir(&container)?;
        remove_dir(&dir.join(BUNDLES).join(bundle_id))?;
        let app = device.apps.remove(index);
        self.save(&device)?;
        Ok((device, app))
    }

    /// The app's data container on the device.
    pub fn container(&self, device: &Device, bundle_id: &str) -> PathBuf {
        self.device_dir(device).join(CONTAINERS).join(bundle_id)
    }

    /// Where an installed app's bundle is.
    pub fn bundle_path(&self, device: &Device, app: &InstalledApp) -> PathBuf {
        if app.copied() { self.device_dir(device).join(&app.bundle) } else { app.bundle.clone() }
    }

    /// Prepares the app's container for a launch: creates it and brings back
    /// the keychain an earlier installation left.
    pub fn prepare_container(&self, device: &Device, bundle_id: &str) -> Result<PathBuf, String> {
        if !valid_bundle_id(bundle_id) {
            return Err(format!("{bundle_id:?} is not a valid bundle identifier."));
        }
        let container = self.container(device, bundle_id);
        let private = container.join(PRIVATE_DIR);
        fs::create_dir_all(&private)
            .map_err(|error| format!("Could not create {}: {error}", private.display()))?;
        let kept = self.device_dir(device).join(KEYCHAINS).join(format!("{bundle_id}.plist"));
        if kept.is_file() && !private.join(KEYCHAIN_FILE).exists() {
            fs::rename(&kept, private.join(KEYCHAIN_FILE))
                .map_err(|error| format!("Could not restore the keychain of {bundle_id}: {error}"))?;
        }
        Ok(container)
    }

    /// The apps running on the device now. Removes the records of processes
    /// that ended.
    pub fn sessions(&self, device: &Device) -> Vec<Session> {
        let dir = self.device_dir(device).join(SESSIONS);
        let Ok(entries) = fs::read_dir(&dir) else { return Vec::new() };
        let mut sessions = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            let lock = path.with_extension("lock");
            let alive = fs::OpenOptions::new()
                .write(true)
                .open(&lock)
                .is_ok_and(|file| matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock)));
            let record = fs::read_to_string(&path)
                .ok()
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
            match record {
                Some(json) if alive => sessions.push(Session {
                    pid: json["pid"].as_u64().unwrap_or(0) as u32,
                    bundle_id: json["bundleIdentifier"].as_str().unwrap_or_default().to_owned(),
                }),
                _ if !alive => {
                    let _ = fs::remove_file(&path);
                    let _ = fs::remove_file(&lock);
                }
                _ => {}
            }
        }
        sessions.sort_by_key(|session| session.pid);
        sessions
    }

    fn refuse_if_running(&self, device: &Device, bundle_id: Option<&str>) -> Result<(), String> {
        let running: Vec<_> = self
            .sessions(device)
            .into_iter()
            .filter(|session| bundle_id.is_none_or(|id| session.bundle_id == id))
            .collect();
        match running.first() {
            None => Ok(()),
            Some(session) => Err(format!(
                "{} is running on {} (process {}). Quit it or run `ycode device {}` first.",
                session.bundle_id,
                device.name,
                session.pid,
                match bundle_id {
                    Some(id) => format!("terminate \"{}\" {id}", device.name),
                    None => format!("shutdown \"{}\"", device.name),
                }
            )),
        }
    }

    /// Records that this process runs `bundle_id` on the device, until it
    /// exits (or the returned lock is dropped).
    pub fn start_session(&self, device: &Device, bundle_id: &str) -> Result<fs::File, String> {
        let dir = self.device_dir(device).join(SESSIONS);
        fs::create_dir_all(&dir).map_err(|error| format!("Could not create {}: {error}", dir.display()))?;
        let pid = std::process::id();
        let lock_path = dir.join(format!("{pid}.lock"));
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(|error| format!("Could not open {}: {error}", lock_path.display()))?;
        lock.lock()
            .map_err(|error| format!("Could not lock {}: {error}", lock_path.display()))?;
        let record = serde_json::json!({ "pid": pid, "bundleIdentifier": bundle_id, "started": now() });
        fs::write(dir.join(format!("{pid}.json")), record.to_string())
            .map_err(|error| format!("Could not record the running app: {error}"))?;
        Ok(lock)
    }
}

fn find_in<'a>(devices: &'a [Device], key: &str) -> Result<&'a Device, String> {
    devices
        .iter()
        .find(|device| device.uuid.eq_ignore_ascii_case(key))
        .or_else(|| devices.iter().find(|device| device.name == key))
        .or_else(|| devices.iter().find(|device| device.name.to_lowercase() == key.to_lowercase()))
        .ok_or_else(|| {
            if devices.is_empty() {
                format!("There is no device {key:?}. Create one with `ycode device create <name>`.")
            } else {
                let names: Vec<_> = devices.iter().map(|device| format!("{:?}", device.name)).collect();
                format!("There is no device {key:?}. Devices: {}.", names.join(", "))
            }
        })
}

fn record_app(device: &mut Device, info: &BundleInfo, bundle: PathBuf) -> InstalledApp {
    let app = InstalledApp {
        bundle_id: info.bundle_id.clone(),
        name: info.name.clone(),
        version: info.version.clone(),
        bundle,
    };
    match device.apps.iter_mut().find(|installed| installed.bundle_id == app.bundle_id) {
        Some(installed) => *installed = app.clone(),
        None => device.apps.push(app.clone()),
    }
    app
}

/// What the device records about an app bundle.
struct BundleInfo {
    bundle_id: String,
    name: String,
    version: String,
}

impl BundleInfo {
    fn read(app: &Path) -> Result<Self, String> {
        let plist_path = app.join("Info.plist");
        let info = plist::Value::from_file(&plist_path)
            .ok()
            .and_then(plist::Value::into_dictionary)
            .ok_or_else(|| format!("{} is not an app bundle: it has no readable Info.plist.", app.display()))?;
        let string = |key: &str| {
            info.get(key)
                .and_then(plist::Value::as_string)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let bundle_id = string("CFBundleIdentifier")
            .ok_or_else(|| format!("{} has no CFBundleIdentifier.", plist_path.display()))?;
        if !valid_bundle_id(&bundle_id) {
            return Err(format!("{bundle_id:?} in {} is not a valid bundle identifier.", plist_path.display()));
        }
        let name = string("CFBundleDisplayName")
            .or_else(|| string("CFBundleName"))
            .unwrap_or_else(|| bundle_id.clone());
        let version = string("CFBundleShortVersionString")
            .or_else(|| string("CFBundleVersion"))
            .unwrap_or_default();
        Ok(Self { bundle_id, name, version })
    }
}

fn remove_dir(path: &Path) -> Result<(), String> {
    match fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("Could not remove {}: {error}", path.display())),
    }
}

/// Copies a folder tree, following symbolic links.
fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    fn copy(from: &Path, to: &Path, depth: usize) -> io::Result<()> {
        if depth > 64 {
            return Err(io::Error::other("the folder tree is too deep"));
        }
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            let source = entry.path();
            let target = to.join(entry.file_name());
            if fs::metadata(&source)?.is_dir() {
                copy(&source, &target, depth + 1)?;
            } else {
                fs::copy(&source, &target)?;
            }
        }
        Ok(())
    }
    copy(from, to, 0).map_err(|error| format!("Could not copy {} to {}: {error}", from.display(), to.display()))
}

/// Stops a process, as `xcrun simctl terminate` does.
fn kill(pid: u32) -> Result<(), String> {
    #[cfg(unix)]
    {
        let pid = libc::pid_t::try_from(pid).map_err(|_| format!("Invalid process {pid}."))?;
        // SAFETY: kill takes no pointers.
        if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
            return Err(format!("Could not stop process {pid}: {}", io::Error::last_os_error()));
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        let status = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .stdout(std::process::Stdio::null())
            .status()
            .map_err(|error| format!("Could not run taskkill: {error}"))?;
        if status.success() { Ok(()) } else { Err(format!("Could not stop process {pid}.")) }
    }
}

// ---------------------------------------------------------------------------
// The device this process runs apps on.

struct Active {
    store: Store,
    uuid: String,
    name: String,
    /// The running app's session lock, held until the process exits.
    session: Mutex<Option<fs::File>>,
}

static ACTIVE: OnceLock<Active> = OnceLock::new();

/// Runs this process's apps on the device `key`: sets the `YCODE_*`
/// variables for its profile and settings that aren't set already, and makes
/// [`launch_container`] use its containers. Call it before other threads start.
pub fn activate(key: &str) -> Result<(), String> {
    let store = Store::open()?;
    let device = store.find(key)?;
    let mut variables = vec![("YCODE_DEVICE_PROFILE", device.profile.option().to_owned())];
    for (name, variable) in SETTINGS {
        if let Some(value) = device.settings.get(name) {
            variables.push((variable, value.clone()));
        }
    }
    for (variable, value) in variables {
        if env::var_os(variable).is_none() {
            // SAFETY: called while Ycode is single-threaded.
            unsafe { env::set_var(variable, value) };
        }
    }
    let active = Active {
        store,
        uuid: device.uuid.clone(),
        name: device.name.clone(),
        session: Mutex::new(None),
    };
    if ACTIVE.set(active).is_err() {
        return Err("A device was already chosen.".into());
    }
    Ok(())
}

/// [`activate`] with `YCODE_DEVICE`, if it is set.
pub fn activate_from_env() -> Result<(), String> {
    match env::var("YCODE_DEVICE") {
        Ok(key) if !key.is_empty() => activate(&key),
        _ => Ok(()),
    }
}

/// The active device's `name` setting as its manifest holds it now, so a
/// running app sees `ycode device set` and `ycode device status-bar`
/// changes; `None` without an active device.
pub fn active_setting(name: &str) -> Option<Option<String>> {
    let active = ACTIVE.get()?;
    let text = fs::read_to_string(active.store.root.join(&active.uuid).join(MANIFEST)).ok()?;
    let device = Device::from_json(&serde_json::from_str(&text).ok()?).ok()?;
    Some(device.settings.get(name).cloned())
}

/// The active device's name, as `UIDevice.name` reports it.
pub fn active_name() -> Option<&'static str> {
    ACTIVE.get().map(|active| active.name.as_str())
}

/// On the active device, the data container for the app `bundle_id` (whose
/// bundle is at `app`), after recording the app as installed and running.
/// `None` without an active device.
pub fn launch_container(bundle_id: &str, app: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let Some(active) = ACTIVE.get() else { return Ok(None) };
    let device = active.store.find(&active.uuid)?;
    if let Some(app) = app {
        let installed_here = device
            .app(bundle_id)
            .map(|installed| active.store.bundle_path(&device, installed))
            .and_then(|path| crate::flutter_run::canonical(path).ok());
        if installed_here != crate::flutter_run::canonical(app).ok() {
            active.store.register(&active.uuid, app)?;
        }
    }
    let container = active.store.prepare_container(&device, bundle_id)?;
    let mut session = active.session.lock().unwrap();
    *session = None;
    *session = Some(active.store.start_session(&device, bundle_id)?);
    Ok(Some(container))
}

/// `path` if it exists, else the bundle of the app with that bundle
/// identifier on the active device.
pub fn resolve_app(path: PathBuf) -> Result<PathBuf, String> {
    let Some(active) = ACTIVE.get() else { return Ok(path) };
    if path.exists() {
        return Ok(path);
    }
    let Some(id) = path.to_str().filter(|id| valid_bundle_id(id)) else { return Ok(path) };
    let device = active.store.find(&active.uuid)?;
    let app = device
        .app(id)
        .ok_or_else(|| format!("{id} is neither a file nor an app installed on {}.", device.name))?;
    Ok(active.store.bundle_path(&device, app))
}

/// The bundle identifiers and bundles of the apps installed on the active
/// device, in installation order, for the home screen.
pub fn home_screen_apps() -> Vec<(String, PathBuf)> {
    let Some(active) = ACTIVE.get() else { return Vec::new() };
    let Ok(device) = active.store.find(&active.uuid) else { return Vec::new() };
    device
        .apps
        .iter()
        .map(|app| (app.bundle_id.clone(), active.store.bundle_path(&device, app)))
        .collect()
}

/// Takes `--device <name>` out of the arguments before any `--`.
pub fn take_device_option(args: &mut Vec<OsString>) -> Result<Option<String>, String> {
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let Some(index) = args[..end].iter().position(|arg| arg == "--device") else {
        return Ok(None);
    };
    let value = args
        .get(index + 1)
        .filter(|_| index + 1 < end)
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or("--device requires a device name.")?;
    args.drain(index..index + 2);
    Ok(Some(value))
}

// ---------------------------------------------------------------------------
// `ycode device …`

/// `ycode device …`, with the arguments after `device`.
pub fn run(args: impl Iterator<Item = OsString>) -> Result<ExitCode, String> {
    let args = args
        .map(|arg| {
            arg.into_string()
                .map_err(|arg| format!("Argument {} is not valid Unicode.", arg.to_string_lossy()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let Some((command, rest)) = args.split_first() else {
        return Err(USAGE.into());
    };
    let rest: Vec<&str> = rest.iter().map(String::as_str).collect();
    let store = Store::open()?;
    let out = &mut io::stdout().lock();
    let write_error = |error: io::Error| error.to_string();
    match (command.as_str(), rest.as_slice()) {
        ("create", [name, options @ ..]) => {
            let profile = match options {
                [] => DeviceProfile::default(),
                ["--profile", profile] => DeviceProfile::from_option(profile).ok_or_else(|| {
                    format!("Unknown profile {profile:?}. Use one of: {}.", profile_names().join(", "))
                })?,
                _ => return Err(USAGE.into()),
            };
            let device = store.create(name, profile)?;
            writeln!(out, "{}", device.uuid).map_err(write_error)?;
            eprintln!("Created {:?} ({}).", device.name, device.profile.label());
            refresh_flutter_devices(&store);
        }
        ("list", options) => {
            let json = match options {
                [] => false,
                ["--json"] => true,
                _ => return Err(USAGE.into()),
            };
            let devices = store.list()?;
            if json {
                let list: Vec<_> = devices
                    .iter()
                    .map(|device| {
                        let mut value = device.to_json();
                        value["path"] = path_text(&store.device_dir(device)).into();
                        value["state"] = state(&store.sessions(device)).into();
                        value["running"] = store
                            .sessions(device)
                            .iter()
                            .map(|session| serde_json::json!({"pid": session.pid, "bundleIdentifier": session.bundle_id}))
                            .collect();
                        value
                    })
                    .collect();
                writeln!(out, "{}", serde_json::to_string_pretty(&list).map_err(|error| error.to_string())?)
                    .map_err(write_error)?;
            } else if devices.is_empty() {
                writeln!(out, "No devices. Create one with `ycode device create <name> [--profile <profile>]`.")
                    .map_err(write_error)?;
            } else {
                for device in &devices {
                    write!(out, "{}", describe(&store, device)).map_err(write_error)?;
                }
            }
        }
        ("profiles", []) => {
            for profile in DeviceProfile::ALL {
                writeln!(out, "{:<16} {}", profile.option(), profile.label()).map_err(write_error)?;
            }
        }
        ("rename", [key, name]) => {
            let device = store.rename(key, name)?;
            eprintln!("Renamed the device to {:?}.", device.name);
            refresh_flutter_devices(&store);
        }
        ("clone", [key, name]) => {
            let device = store.clone_device(key, name)?;
            writeln!(out, "{}", device.uuid).map_err(write_error)?;
            eprintln!("Created {:?} as a copy of {key:?}.", device.name);
            refresh_flutter_devices(&store);
        }
        ("erase", [key, options @ ..]) => {
            let keep_apps = match options {
                [] => false,
                ["--keep-apps"] => true,
                _ => return Err(USAGE.into()),
            };
            let device = store.erase(key, keep_apps)?;
            eprintln!(
                "Erased {:?}: {}.",
                device.name,
                if keep_apps {
                    "app data, keychains, and settings; the apps stay installed"
                } else {
                    "apps, app data, keychains, and settings"
                }
            );
        }
        ("delete", [key]) => {
            let device = store.delete(key)?;
            eprintln!("Deleted {:?}.", device.name);
            refresh_flutter_devices(&store);
        }
        ("set", [key, pairs @ ..]) if !pairs.is_empty() => {
            let pairs = pairs
                .iter()
                .map(|pair| {
                    pair.split_once('=')
                        .map(|(name, value)| (name.trim().to_owned(), value.to_owned()))
                        .ok_or_else(|| format!("{pair:?} is not a key=value setting.\n{USAGE}"))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let device = store.set(key, &pairs)?;
            writeln!(out, "{}", settings_text(&device)).map_err(write_error)?;
        }
        ("status-bar", [key, action, flags @ ..]) => {
            use crate::simulator_status_bar::Overrides;
            let device = store.find(key)?;
            let current = Overrides::parse(device.settings.get("status-bar").map_or("", String::as_str))?;
            match (*action, flags) {
                ("override", flags) => {
                    let mut overrides = current;
                    overrides.merge(&Overrides::parse_flags(flags)?);
                    store.set(key, &[("status-bar".to_owned(), overrides.to_spec())])?;
                    writeln!(out, "{}", overrides.describe()).map_err(write_error)?;
                }
                ("clear", []) => {
                    store.set(key, &[("status-bar".to_owned(), String::new())])?;
                    eprintln!("Cleared the status bar overrides of {:?}.", device.name);
                }
                ("list", []) => writeln!(out, "{}", current.describe()).map_err(write_error)?,
                _ => return Err(USAGE.into()),
            }
        }
        ("install", [key, app]) => {
            let (device, app) = store.install(key, Path::new(app))?;
            writeln!(out, "{}", app.bundle_id).map_err(write_error)?;
            eprintln!("Installed {} {} on {:?}.", app.name, app.version, device.name);
        }
        ("uninstall", [key, bundle_id]) => {
            let (device, app) = store.uninstall(key, bundle_id)?;
            eprintln!("Uninstalled {} ({}) from {:?}.", app.name, app.bundle_id, device.name);
        }
        ("apps", [key]) => {
            let device = store.find(key)?;
            let running = store.sessions(&device);
            for app in &device.apps {
                write!(out, "{}", app_line(&store, &device, app, &running)).map_err(write_error)?;
            }
        }
        ("container", [key, bundle_id]) => {
            let device = store.find(key)?;
            if device.app(bundle_id).is_none() {
                return Err(format!("{bundle_id} is not installed on {}.", device.name));
            }
            writeln!(out, "{}", store.container(&device, bundle_id).display()).map_err(write_error)?;
        }
        ("launch", [key, bundle_id, options @ ..]) => {
            return launch(&store, key, bundle_id, options);
        }
        ("terminate", [key, bundle_id]) => {
            let device = store.find(key)?;
            let sessions: Vec<_> = store
                .sessions(&device)
                .into_iter()
                .filter(|session| session.bundle_id == *bundle_id)
                .collect();
            if sessions.is_empty() {
                return Err(format!("{bundle_id} is not running on {}.", device.name));
            }
            for session in sessions {
                kill(session.pid)?;
                eprintln!("Stopped {bundle_id} (process {}).", session.pid);
            }
        }
        ("shutdown", [key]) => {
            let device = store.find(key)?;
            let sessions = store.sessions(&device);
            for session in &sessions {
                kill(session.pid)?;
                eprintln!("Stopped {} (process {}).", session.bundle_id, session.pid);
            }
            if sessions.is_empty() {
                eprintln!("Nothing is running on {:?}.", device.name);
            }
        }
        _ => return Err(USAGE.into()),
    }
    Ok(ExitCode::SUCCESS)
}

fn profile_names() -> Vec<&'static str> {
    DeviceProfile::ALL.iter().map(|profile| profile.option()).collect()
}

fn state(sessions: &[Session]) -> &'static str {
    if sessions.is_empty() { "Shutdown" } else { "Booted" }
}

fn settings_text(device: &Device) -> String {
    if device.settings.is_empty() {
        return "settings: (defaults)".into();
    }
    let pairs: Vec<_> = device.settings.iter().map(|(key, value)| format!("{key}={value}")).collect();
    format!("settings: {}", pairs.join(" "))
}

fn app_line(store: &Store, device: &Device, app: &InstalledApp, running: &[Session]) -> String {
    let pid = running.iter().find(|session| session.bundle_id == app.bundle_id).map(|session| session.pid);
    format!(
        "{}\t{}\t{}\t{}{}\n",
        app.bundle_id,
        app.name,
        if app.version.is_empty() { "-" } else { &app.version },
        store.bundle_path(device, app).display(),
        pid.map(|pid| format!("\trunning (process {pid})")).unwrap_or_default()
    )
}

fn describe(store: &Store, device: &Device) -> String {
    let running = store.sessions(device);
    let mut text = format!(
        "{} ({}, {}) {}\n    {}\n",
        device.name,
        device.profile.option(),
        state(&running),
        device.uuid,
        settings_text(device)
    );
    if device.apps.is_empty() {
        text.push_str("    apps: none\n");
    }
    for app in &device.apps {
        text.push_str("    ");
        text.push_str(&app_line(store, device, app, &running));
    }
    text
}

/// `ycode device launch`: runs an installed app on the device, headless (as
/// `ycode simulate` does) or in the preview window.
fn launch(store: &Store, key: &str, bundle_id: &str, options: &[&str]) -> Result<ExitCode, String> {
    let mut headless = false;
    let mut screenshot = None;
    let mut arguments = None;
    let mut index = 0;
    while index < options.len() {
        match options[index] {
            "--headless" => headless = true,
            "--screenshot" if screenshot.is_none() => {
                index += 1;
                let path = options.get(index).filter(|path| !path.is_empty());
                screenshot = Some(PathBuf::from(path.ok_or("--screenshot requires an output path.")?));
            }
            "--" => {
                arguments = Some(options[index + 1..].join(" "));
                break;
            }
            _ => return Err(USAGE.into()),
        }
        index += 1;
    }
    let device = store.find(key)?;
    let app = device
        .app(bundle_id)
        .ok_or_else(|| format!("{bundle_id} is not installed on {}. Install it with `ycode device install`.", device.name))?;
    let bundle = store.bundle_path(&device, app);
    if !bundle.join("Info.plist").is_file() {
        return Err(format!(
            "The app {bundle_id} was installed from {}, which is gone. Install it again.",
            bundle.display()
        ));
    }
    activate(&device.uuid)?;
    if let Some(arguments) = arguments {
        // SAFETY: Ycode is single-threaded until the simulator starts.
        unsafe { env::set_var("YCODE_APP_ARGUMENTS", arguments) };
    }
    if headless || screenshot.is_some() {
        simulator::run(&bundle, screenshot.as_deref(), None, simulator::ScriptedLinks::default().with_env())
    } else {
        crate::simulator_preview::launch_app(bundle)
    }
}

/// After a device is created, renamed, or deleted: updates Flutter's custom
/// devices if `ycode flutter setup-device` added Ycode there.
fn refresh_flutter_devices(store: &Store) {
    match store.list() {
        Ok(devices) => {
            if let Err(error) = crate::flutter_device::refresh_named_devices(&devices) {
                eprintln!("Could not update Flutter's device list ({error}); run `ycode flutter setup-device`.");
            }
        }
        Err(error) => eprintln!("{error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(dir: &Path, id: &str, version: &str) -> PathBuf {
        let app = dir.join(format!("{id}.app"));
        fs::create_dir_all(app.join("Frameworks")).unwrap();
        let mut info = plist::Dictionary::new();
        info.insert("CFBundleIdentifier".into(), id.into());
        info.insert("CFBundleName".into(), format!("Name {id}").into());
        info.insert("CFBundleShortVersionString".into(), version.into());
        plist::Value::Dictionary(info).to_file_xml(app.join("Info.plist")).unwrap();
        fs::write(app.join("Frameworks/code"), version).unwrap();
        app
    }

    #[test]
    fn validates_names_bundle_ids_and_settings() {
        for good in ["Phone", "My iPhone 16 (dark)", "Té-st_1.0+'x'", &"x".repeat(64)] {
            assert!(validate_name(good).is_ok(), "{good}");
        }
        for bad in ["", " a", "a ", "-a", "a/b", "a\\b", "a:b", "a\nb", &"x".repeat(65), "a\"b"] {
            assert!(validate_name(bad).is_err(), "{bad:?}");
        }
        assert!(valid_bundle_id("com.example.App-1"));
        for bad in ["", ".x", "a..b", "a/b", "a b", "../x", "a\\b"] {
            assert!(!valid_bundle_id(bad), "{bad:?}");
        }
        assert_eq!(validate_setting("appearance", "dark").unwrap(), "dark");
        assert_eq!(validate_setting("locale", "fr_FR").unwrap(), "fr_FR");
        assert_eq!(validate_setting("network", "OFF").unwrap(), "offline");
        assert_eq!(
            validate_setting("status-bar", "batterylevel=50, time=9:41").unwrap(),
            "time=9:41,batteryLevel=50"
        );
        assert!(validate_setting("status-bar", "wifiBars=7").is_err());
        assert_eq!(validate_setting("location", "48.85,2.35").unwrap(), "48.85,2.35");
        assert!(validate_setting("permissions", "camera=deny;default=allow").is_ok());
        assert!(validate_setting("appearance", "blue").is_err());
        assert!(validate_setting("time-zone", "Mars/Olympus").is_err());
        assert!(validate_setting("permissions", "camera=maybe").is_err());
        assert!(validate_setting("photos", "/nonexistent/folder").is_err());
        assert!(validate_setting("colour", "red").is_err());
    }

    #[test]
    fn creates_lists_renames_clones_and_deletes_devices() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("Devices"));
        assert!(store.list().unwrap().is_empty());
        let phone = store.create("Phone", DeviceProfile::default()).unwrap();
        let pad = store
            .create("Pad", DeviceProfile::from_option("ipad-air-13").unwrap())
            .unwrap();
        assert!(store.create("phone", DeviceProfile::default()).is_err(), "names ignore case");
        assert!(store.create("bad/name", DeviceProfile::default()).is_err());
        let names: Vec<_> = store.list().unwrap().into_iter().map(|device| device.name).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"Phone".to_owned()) && names.contains(&"Pad".to_owned()));
        assert_eq!(store.find("PAD").unwrap().profile.option(), "ipad-air-13");
        assert_eq!(store.find(&phone.uuid.to_lowercase()).unwrap().name, "Phone");
        assert!(store.find("Watch").is_err());

        assert!(store.rename("Phone", "Pad").is_err());
        let renamed = store.rename("Phone", "Work Phone").unwrap();
        assert_eq!(renamed.uuid, phone.uuid);
        assert!(store.find("Phone").is_err());
        assert_eq!(store.rename("work phone", "Work Phone").unwrap().name, "Work Phone");

        let installed = app(dir.path(), "com.example.a", "1.0");
        store.install("Pad", &installed).unwrap();
        fs::create_dir_all(store.container(&pad, "com.example.a").join("Documents")).unwrap();
        fs::write(store.container(&pad, "com.example.a").join("Documents/note"), "hi").unwrap();
        let copy = store.clone_device("Pad", "Pad 2").unwrap();
        assert_ne!(copy.uuid, pad.uuid);
        assert_eq!(copy.apps, store.find("Pad").unwrap().apps);
        assert_eq!(fs::read_to_string(store.container(&copy, "com.example.a").join("Documents/note")).unwrap(), "hi");
        assert!(store.bundle_path(&copy, &copy.apps[0]).starts_with(store.device_dir(&copy)));

        store.delete("Pad").unwrap();
        assert!(!store.device_dir(&pad).exists());
        assert!(store.find("Pad").is_err());
        assert_eq!(store.list().unwrap().len(), 2);
        // A folder without a manifest, as a crash midway leaves, is ignored.
        fs::create_dir_all(dir.path().join("Devices/stray")).unwrap();
        assert_eq!(store.list().unwrap().len(), 2);
    }

    #[test]
    fn installs_updates_uninstalls_and_erases_apps() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("Devices"));
        let device = store.create("Phone", DeviceProfile::default()).unwrap();
        let v1 = app(&dir.path().join("v1"), "com.example.a", "1.0");
        let (_, installed) = store.install("Phone", &v1).unwrap();
        assert!(installed.copied());
        assert_eq!(installed.name, "Name com.example.a");
        let bundle = store.bundle_path(&device, &installed);
        assert_eq!(fs::read_to_string(bundle.join("Frameworks/code")).unwrap(), "1.0");
        assert!(store.install("Phone", dir.path()).is_err(), "not an app bundle");

        // App data and keychain, as a launch leaves them.
        let container = store.prepare_container(&device, "com.example.a").unwrap();
        fs::write(container.join(".ycode").join(KEYCHAIN_FILE), "secret").unwrap();
        fs::create_dir_all(container.join("Library/Preferences")).unwrap();
        fs::write(container.join("Library/Preferences/p.plist"), "prefs").unwrap();

        // An update replaces the bundle and keeps the data.
        let v2 = app(&dir.path().join("v2"), "com.example.a", "2.0");
        let (device_after, updated) = store.install("Phone", &v2).unwrap();
        assert_eq!(device_after.apps.len(), 1);
        assert_eq!(updated.version, "2.0");
        assert_eq!(fs::read_to_string(bundle.join("Frameworks/code")).unwrap(), "2.0");
        assert!(container.join("Library/Preferences/p.plist").is_file());

        // Running a build from elsewhere records it in place of the copy.
        let linked = store.register("Phone", &v1).unwrap();
        assert!(!linked.copied());
        assert!(!store.device_dir(&device).join(BUNDLES).join("com.example.a").exists());
        let b = app(dir.path(), "com.example.b", "1");
        store.register("Phone", &b).unwrap();
        let ids: Vec<_> = store.find("Phone").unwrap().apps.into_iter().map(|app| app.bundle_id).collect();
        assert_eq!(ids, ["com.example.a", "com.example.b"]);

        // Uninstalling removes the data but keeps the keychain for a reinstall.
        store.uninstall("Phone", "com.example.a").unwrap();
        assert!(!container.exists());
        assert!(store.uninstall("Phone", "com.example.a").is_err());
        store.install("Phone", &v2).unwrap();
        let container = store.prepare_container(&device, "com.example.a").unwrap();
        assert_eq!(fs::read_to_string(container.join(".ycode").join(KEYCHAIN_FILE)).unwrap(), "secret");
        assert!(!container.join("Library/Preferences/p.plist").exists());

        // Settings, then erasing with and without the apps.
        let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect()
        };
        let set = store.set("Phone", &pairs(&[("appearance", "dark"), ("locale", "fr_FR")])).unwrap();
        assert_eq!(set.settings.get("locale").map(String::as_str), Some("fr_FR"));
        assert!(store.set("Phone", &pairs(&[("appearance", "blue")])).is_err());
        let set = store.set("Phone", &pairs(&[("locale", "")])).unwrap();
        assert!(!set.settings.contains_key("locale"));
        let erased = store.erase("Phone", true).unwrap();
        assert_eq!(erased.apps.len(), 2);
        assert!(erased.settings.is_empty());
        assert!(!container.exists());
        let erased = store.erase("Phone", false).unwrap();
        assert!(erased.apps.is_empty());
        assert!(!store.device_dir(&device).join(BUNDLES).exists());
    }

    #[test]
    fn running_apps_block_erasing_and_stale_sessions_are_cleaned() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path().join("Devices"));
        let device = store.create("Phone", DeviceProfile::default()).unwrap();
        let v1 = app(dir.path(), "com.example.a", "1.0");
        store.install("Phone", &v1).unwrap();
        let session = store.start_session(&device, "com.example.a").unwrap();
        let running = store.sessions(&device);
        assert_eq!(running, [Session { pid: std::process::id(), bundle_id: "com.example.a".into() }]);
        assert!(store.erase("Phone", false).is_err());
        assert!(store.uninstall("Phone", "com.example.a").is_err());
        assert!(store.delete("Phone").is_err());
        drop(session);
        assert!(store.sessions(&device).is_empty());
        assert!(fs::read_dir(store.device_dir(&device).join(SESSIONS)).unwrap().next().is_none());
        store.delete("Phone").unwrap();
    }

    #[test]
    fn concurrent_changes_keep_every_update() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Devices");
        Store::new(root.clone()).create("Phone", DeviceProfile::default()).unwrap();
        let apps: Vec<_> = (0..8).map(|index| app(dir.path(), &format!("com.example.app{index}"), "1")).collect();
        std::thread::scope(|scope| {
            for app in &apps {
                let root = root.clone();
                scope.spawn(move || Store::new(root).register("Phone", app).unwrap());
            }
            for index in 0..8 {
                let root = root.clone();
                scope.spawn(move || {
                    let store = Store::new(root);
                    store.create(&format!("Device {index}"), DeviceProfile::default()).unwrap();
                });
            }
        });
        let store = Store::new(root);
        assert_eq!(store.find("Phone").unwrap().apps.len(), 8);
        assert_eq!(store.list().unwrap().len(), 9);
    }

    #[test]
    fn takes_the_device_option_before_app_arguments() {
        let mut args: Vec<OsString> = ["app", "--device", "My Phone", "--screenshot", "x.png"]
            .into_iter()
            .map(OsString::from)
            .collect();
        assert_eq!(take_device_option(&mut args).unwrap().as_deref(), Some("My Phone"));
        assert_eq!(args, ["app", "--screenshot", "x.png"]);
        let mut args: Vec<OsString> = ["run", "--", "--device", "x"].into_iter().map(OsString::from).collect();
        assert_eq!(take_device_option(&mut args).unwrap(), None);
        let mut args: Vec<OsString> = ["--device"].into_iter().map(OsString::from).collect();
        assert!(take_device_option(&mut args).is_err());
    }

    #[test]
    fn manifests_round_trip() {
        let mut device = Device::new("Phone".into(), DeviceProfile::from_option("iphone-16-pro").unwrap());
        device.settings.insert("appearance".into(), "dark".into());
        device.apps.push(InstalledApp {
            bundle_id: "com.example.a".into(),
            name: "A".into(),
            version: "1".into(),
            bundle: Path::new(BUNDLES).join("com.example.a").join("A.app"),
        });
        let json = device.to_json();
        assert_eq!(json["apps"][0]["bundle"], "Bundles/com.example.a/A.app");
        assert_eq!(Device::from_json(&json).unwrap(), device);
    }
}
