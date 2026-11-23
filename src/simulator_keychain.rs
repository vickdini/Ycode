//! The app's keychain: `SecItemAdd`, `SecItemCopyMatching`, `SecItemUpdate`, and
//! `SecItemDelete` over generic and internet passwords.
//!
//! Queries arrive as property list dictionaries keyed by the Security framework's
//! attribute strings (`kSecAttrAccount` is `"acct"`, and so on), so the store works on
//! [`plist::Dictionary`] values and the simulator only converts the guest's
//! `CFDictionary` objects.
//!
//! # Storage and persistence
//!
//! Each app has one keychain, saved as a binary property list in the app container's
//! private area ([`Container::write_private`]), which the app's own file APIs cannot
//! reach. The store loads it on first use and saves it after every change. Like the
//! rest of the container it lives in memory unless `YCODE_APP_CONTAINER` mirrors the
//! container to a host folder; then it is `.ycode/keychain.plist` in that folder and
//! survives restarts. On a device the keychain also survives deleting the app; Ycode
//! has no separate install step, so its keychain lasts exactly as long as the
//! container folder does, and a fresh container is an erased keychain.
//!
//! # Matching
//!
//! An item matches a query when it has the query's class and every attribute in the
//! query has the same value in the item. As on iOS:
//!
//! - Without `kSecAttrSynchronizable` a query matches only items that do not
//!   synchronize; `kSecAttrSynchronizableAny` matches both.
//! - Without `kSecAttrAccessGroup` a query matches every access group the app has. A
//!   new item goes into the app's default group. Naming a group the app lacks fails
//!   with `errSecMissingEntitlement`.
//! - New items default to `kSecAttrAccessibleWhenUnlocked`. Accessibility is stored,
//!   matched, and returned, but the simulated device never locks, so it never hides
//!   an item.
//! - The primary key of a generic password is its class, account, service, access
//!   group, and synchronizable flag; adding or updating a second item with the same
//!   key fails with `errSecDuplicateItem`.
//! - `kSecMatchLimit` defaults to one item. `kSecReturnData` and
//!   `kSecReturnAttributes` choose between the data, an attribute dictionary (with
//!   `v_Data` when both are set), or no result.
//!
//! Creation and modification dates, persistent references, item references, access
//! control objects, and keys, certificates, and identities are not modeled.

use crate::simulator_container::Container;

pub const ERR_SEC_SUCCESS: i32 = 0;
pub const ERR_SEC_UNIMPLEMENTED: i32 = -4;
pub const ERR_SEC_IO: i32 = -36;
pub const ERR_SEC_PARAM: i32 = -50;
pub const ERR_SEC_DUPLICATE_ITEM: i32 = -25299;
pub const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;
pub const ERR_SEC_MISSING_ENTITLEMENT: i32 = -34018;

/// Name of the keychain file in the container's private area.
pub const KEYCHAIN_FILE: &str = "keychain.plist";
const FORMAT_VERSION: u64 = 1;
const MAX_ITEMS: usize = 4096;
const MAX_VALUE_BYTES: usize = 1 << 20;

const CLASS: &str = "class";
const CLASS_GENERIC_PASSWORD: &str = "genp";
const CLASS_INTERNET_PASSWORD: &str = "inet";
const CLASS_OTHER: [&str; 3] = ["keys", "cert", "idnt"];
const ACCESS_GROUP: &str = "agrp";
const ACCESSIBLE: &str = "pdmn";
const ACCESSIBLE_WHEN_UNLOCKED: &str = "ak";
const ACCESSIBLE_VALUES: [&str; 7] = ["ak", "ck", "dk", "aku", "cku", "dku", "akpu"];
const SYNCHRONIZABLE: &str = "sync";
const SYNCHRONIZABLE_ANY: &str = "syna";
const VALUE_DATA: &str = "v_Data";
const VALUE_PERSISTENT_REF: &str = "v_PersistentRef";
const VALUE_REF: &str = "v_Ref";
const RETURN_DATA: &str = "r_Data";
const RETURN_ATTRIBUTES: &str = "r_Attributes";
const RETURN_REF: &str = "r_Ref";
const RETURN_PERSISTENT_REF: &str = "r_PersistentRef";
const MATCH_LIMIT: &str = "m_Limit";
const MATCH_LIMIT_ONE: &str = "m_LimitOne";
const MATCH_LIMIT_ALL: &str = "m_LimitAll";
/// `kSecUseDataProtectionKeychain`, which iOS always uses.
const USE_DATA_PROTECTION: &str = "nleg";
/// Attributes whose values are Booleans, which may arrive as numbers.
const BOOLEAN_ATTRIBUTES: [&str; 3] = [SYNCHRONIZABLE, "invi", "nega"];
const GENERIC_PRIMARY_KEY: [&str; 4] = ["acct", "svce", ACCESS_GROUP, SYNCHRONIZABLE];
const INTERNET_PRIMARY_KEY: [&str; 9] = [
    "acct",
    "sdmn",
    "srvr",
    "ptcl",
    "atyp",
    "port",
    "path",
    ACCESS_GROUP,
    SYNCHRONIZABLE,
];

/// The Security framework's `CFString` constants and their values, as
/// `SecItemConstants.c` defines them.
pub const SECURITY_STRING_GLOBALS: &[(&str, &[u8])] = &[
    ("_kSecClass", b"class"),
    ("_kSecClassGenericPassword", b"genp"),
    ("_kSecClassInternetPassword", b"inet"),
    ("_kSecClassCertificate", b"cert"),
    ("_kSecClassKey", b"keys"),
    ("_kSecClassIdentity", b"idnt"),
    ("_kSecAttrAccessible", b"pdmn"),
    ("_kSecAttrAccessibleWhenUnlocked", b"ak"),
    ("_kSecAttrAccessibleAfterFirstUnlock", b"ck"),
    ("_kSecAttrAccessibleAlways", b"dk"),
    ("_kSecAttrAccessibleWhenUnlockedThisDeviceOnly", b"aku"),
    ("_kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly", b"cku"),
    ("_kSecAttrAccessibleAlwaysThisDeviceOnly", b"dku"),
    ("_kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly", b"akpu"),
    ("_kSecAttrAccessControl", b"accc"),
    ("_kSecAttrAccessGroup", b"agrp"),
    ("_kSecAttrSynchronizable", b"sync"),
    ("_kSecAttrSynchronizableAny", b"syna"),
    ("_kSecAttrCreationDate", b"cdat"),
    ("_kSecAttrModificationDate", b"mdat"),
    ("_kSecAttrDescription", b"desc"),
    ("_kSecAttrComment", b"icmt"),
    ("_kSecAttrCreator", b"crtr"),
    ("_kSecAttrType", b"type"),
    ("_kSecAttrLabel", b"labl"),
    ("_kSecAttrIsInvisible", b"invi"),
    ("_kSecAttrIsNegative", b"nega"),
    ("_kSecAttrAccount", b"acct"),
    ("_kSecAttrService", b"svce"),
    ("_kSecAttrGeneric", b"gena"),
    ("_kSecAttrSecurityDomain", b"sdmn"),
    ("_kSecAttrServer", b"srvr"),
    ("_kSecAttrProtocol", b"ptcl"),
    ("_kSecAttrAuthenticationType", b"atyp"),
    ("_kSecAttrPort", b"port"),
    ("_kSecAttrPath", b"path"),
    ("_kSecAttrKeyClass", b"kcls"),
    ("_kSecAttrApplicationLabel", b"klbl"),
    ("_kSecAttrIsPermanent", b"perm"),
    ("_kSecAttrApplicationTag", b"atag"),
    ("_kSecAttrKeyType", b"type"),
    ("_kSecAttrKeySizeInBits", b"bsiz"),
    ("_kSecAttrTokenID", b"tkid"),
    ("_kSecAttrTokenIDSecureEnclave", b"com.apple.setoken"),
    ("_kSecAttrKeyTypeRSA", b"42"),
    ("_kSecAttrKeyTypeECSECPrimeRandom", b"73"),
    ("_kSecPrivateKeyAttrs", b"private"),
    ("_kSecPublicKeyAttrs", b"public"),
    ("_kSecMatchLimit", b"m_Limit"),
    ("_kSecMatchLimitOne", b"m_LimitOne"),
    ("_kSecMatchLimitAll", b"m_LimitAll"),
    ("_kSecReturnData", b"r_Data"),
    ("_kSecReturnAttributes", b"r_Attributes"),
    ("_kSecReturnRef", b"r_Ref"),
    ("_kSecReturnPersistentRef", b"r_PersistentRef"),
    ("_kSecValueData", b"v_Data"),
    ("_kSecValueRef", b"v_Ref"),
    ("_kSecValuePersistentRef", b"v_PersistentRef"),
    ("_kSecUseAuthenticationUI", b"u_AuthUI"),
    ("_kSecUseAuthenticationUIAllow", b"u_AuthUIA"),
    ("_kSecUseAuthenticationUIFail", b"u_AuthUIF"),
    ("_kSecUseAuthenticationUISkip", b"u_AuthUIS"),
    ("_kSecUseAuthenticationContext", b"u_AuthCtx"),
    ("_kSecUseOperationPrompt", b"u_OpPrompt"),
    ("_kSecUseDataProtectionKeychain", b"nleg"),
    (
        "_kSecKeyAlgorithmECIESEncryptionCofactorX963SHA256AESGCM",
        b"algid:encrypt:ECIES:ECDHC:KDFX963:SHA256:AESGCM",
    ),
];

/// `SecCopyErrorMessageString`'s text for the statuses the store returns.
pub fn error_message(status: i32) -> Option<&'static str> {
    Some(match status {
        ERR_SEC_SUCCESS => "No error.",
        ERR_SEC_UNIMPLEMENTED => "Function or operation not implemented.",
        ERR_SEC_IO => "I/O error.",
        ERR_SEC_PARAM => "One or more parameters passed to a function were not valid.",
        ERR_SEC_DUPLICATE_ITEM => "The specified item already exists in the keychain.",
        ERR_SEC_ITEM_NOT_FOUND => "The specified item could not be found in the keychain.",
        ERR_SEC_MISSING_ENTITLEMENT => "A required entitlement isn't present.",
        _ => return None,
    })
}

/// The access groups an app may use, default first: its `keychain-access-groups`
/// entitlement, its `application-identifier` (the team-prefixed bundle identifier),
/// and its app groups, or the bundle identifier when it has none of these.
pub fn access_groups(
    bundle_identifier: &str,
    entitlements: Option<&plist::Dictionary>,
) -> Vec<String> {
    let mut groups: Vec<String> = Vec::new();
    let strings = |key: &str| -> Vec<String> {
        let value = entitlements.and_then(|entitlements| entitlements.get(key));
        match value {
            Some(plist::Value::Array(items)) => items
                .iter()
                .filter_map(|item| item.as_string().map(str::to_owned))
                .collect(),
            Some(plist::Value::String(text)) => vec![text.clone()],
            _ => Vec::new(),
        }
    };
    for group in strings("keychain-access-groups")
        .into_iter()
        .chain(strings("application-identifier"))
        .chain(strings("com.apple.security.application-groups"))
    {
        if !group.is_empty() && !groups.contains(&group) {
            groups.push(group);
        }
    }
    if groups.is_empty() {
        groups.push(bundle_identifier.to_owned());
    }
    groups
}

/// The entitlements property list a simulator build embeds in the main executable's
/// `__TEXT,__entitlements` section. `image` is a thin 64-bit Mach-O image.
pub fn embedded_entitlements(image: &[u8]) -> Option<plist::Dictionary> {
    const MH_MAGIC_64: u32 = 0xfeed_facf;
    const LC_SEGMENT_64: u32 = 0x19;
    let u32_at = |offset: usize| -> Option<u32> {
        Some(u32::from_le_bytes(
            image.get(offset..offset + 4)?.try_into().ok()?,
        ))
    };
    let u64_at = |offset: usize| -> Option<u64> {
        Some(u64::from_le_bytes(
            image.get(offset..offset + 8)?.try_into().ok()?,
        ))
    };
    let name_is = |offset: usize, name: &[u8]| {
        image
            .get(offset..offset + 16)
            .is_some_and(|field| field.split(|&byte| byte == 0).next() == Some(name))
    };
    if u32_at(0)? != MH_MAGIC_64 {
        return None;
    }
    let mut command = 32;
    for _ in 0..u32_at(16)?.min(1024) {
        let size = u32_at(command + 4)? as usize;
        if size < 8 {
            return None;
        }
        if u32_at(command)? == LC_SEGMENT_64 && name_is(command + 8, b"__TEXT") {
            for index in 0..u32_at(command + 64)? as usize {
                let section = command + 72 + 80 * index;
                if name_is(section, b"__entitlements") {
                    let length = usize::try_from(u64_at(section + 40)?).ok()?;
                    let offset = u32_at(section + 48)? as usize;
                    let bytes = image.get(offset..offset.checked_add(length)?)?;
                    return plist::Value::from_reader(std::io::Cursor::new(bytes))
                        .ok()?
                        .into_dictionary();
                }
            }
        }
        command += size;
    }
    None
}

/// The Security framework functions the simulator routes here.
pub const SECURITY_FUNCTIONS: [&str; 5] = [
    "_SecItemAdd",
    "_SecItemCopyMatching",
    "_SecItemUpdate",
    "_SecItemDelete",
    "_SecCopyErrorMessageString",
];

/// The guest objects a Security call reads and returns.
pub trait SecurityGuest {
    /// The property list form of a query or attribute `CFDictionary`, or `None` when
    /// it holds values that are not property list objects.
    fn dictionary(&self, object: u64) -> Option<plist::Dictionary>;
    /// A new Core Foundation object for a result, returned +1.
    fn object(&mut self, value: &plist::Value) -> Result<u64, String>;
    /// Stores a pointer through a guest out parameter.
    fn store_pointer(&mut self, address: u64, value: u64) -> Result<(), String>;
}

/// Runs one of [`SECURITY_FUNCTIONS`] with the guest's integer arguments and returns
/// its x0: an `OSStatus`, or a `CFStringRef` from `SecCopyErrorMessageString`.
pub fn call(
    name: &str,
    args: [u64; 2],
    guest: &mut dyn SecurityGuest,
    keychain: &mut Keychain,
    container: &mut Container,
) -> Result<u64, String> {
    if name == "_SecCopyErrorMessageString" {
        let status = args[0] as i32;
        return match error_message(status) {
            Some(text) => guest.object(&text.into()),
            None => Ok(0),
        };
    }
    let Some(query) = (args[0] != 0).then(|| guest.dictionary(args[0])).flatten() else {
        return Ok(status_register(ERR_SEC_PARAM));
    };
    let status = match name {
        "_SecItemAdd" | "_SecItemCopyMatching" => {
            let reply = if name == "_SecItemAdd" {
                keychain.add(container, &query)
            } else {
                keychain.copy_matching(container, &query)
            };
            if reply.status == ERR_SEC_SUCCESS && args[1] != 0 {
                let object = match &reply.result {
                    Some(value) => guest.object(value)?,
                    None => 0,
                };
                guest.store_pointer(args[1], object)?;
            }
            reply.status
        }
        "_SecItemUpdate" => match (args[1] != 0).then(|| guest.dictionary(args[1])).flatten() {
            Some(changes) => keychain.update(container, &query, &changes),
            None => ERR_SEC_PARAM,
        },
        "_SecItemDelete" => keychain.delete(container, &query),
        _ => return Err(format!("Unknown Security function {name}.")),
    };
    Ok(status_register(status))
}

/// An `OSStatus` (a 32-bit `int`) in a 64-bit result register.
fn status_register(status: i32) -> u64 {
    u64::from(status as u32)
}

/// The outcome of a keychain call: an `OSStatus` and, for searches, the result object.
#[derive(Debug, PartialEq)]
pub struct Reply {
    pub status: i32,
    pub result: Option<plist::Value>,
}

impl Reply {
    fn status(status: i32) -> Self {
        Self {
            status,
            result: None,
        }
    }
}

/// One app's keychain.
pub struct Keychain {
    groups: Vec<String>,
    items: Vec<plist::Dictionary>,
    loaded: bool,
}

/// The attributes of a query, split from its search and return options.
struct Query {
    class: String,
    attributes: plist::Dictionary,
    return_data: bool,
    return_attributes: bool,
    limit: Option<usize>,
}

fn is_option(key: &str) -> bool {
    key == CLASS
        || key == USE_DATA_PROTECTION
        || ["r_", "m_", "u_", "v_"]
            .iter()
            .any(|prefix| key.starts_with(prefix))
}

fn as_bool(value: &plist::Value) -> Option<bool> {
    match value {
        plist::Value::Boolean(value) => Some(*value),
        plist::Value::Integer(value) => value.as_signed().map(|value| value != 0),
        _ => None,
    }
}

/// Canonical form of an attribute value, so `true` and `1` match.
fn normalize(key: &str, value: &plist::Value) -> Result<plist::Value, i32> {
    if BOOLEAN_ATTRIBUTES.contains(&key) {
        if key == SYNCHRONIZABLE && value.as_string() == Some(SYNCHRONIZABLE_ANY) {
            return Ok(value.clone());
        }
        return as_bool(value)
            .map(plist::Value::Boolean)
            .ok_or(ERR_SEC_PARAM);
    }
    if key == ACCESSIBLE
        && !value
            .as_string()
            .is_some_and(|v| ACCESSIBLE_VALUES.contains(&v))
    {
        return Err(ERR_SEC_PARAM);
    }
    Ok(value.clone())
}

fn flag(dictionary: &plist::Dictionary, key: &str) -> Result<bool, i32> {
    dictionary
        .get(key)
        .map_or(Ok(false), |value| as_bool(value).ok_or(ERR_SEC_PARAM))
}

impl Query {
    fn parse(dictionary: &plist::Dictionary) -> Result<Self, i32> {
        let class = dictionary
            .get(CLASS)
            .and_then(plist::Value::as_string)
            .ok_or(ERR_SEC_PARAM)?;
        if ![CLASS_GENERIC_PASSWORD, CLASS_INTERNET_PASSWORD]
            .iter()
            .chain(&CLASS_OTHER)
            .any(|known| *known == class)
        {
            return Err(ERR_SEC_PARAM);
        }
        let mut attributes = plist::Dictionary::new();
        for (key, value) in dictionary {
            if !is_option(key) {
                attributes.insert(key.clone(), normalize(key, value)?);
            }
        }
        let limit = match dictionary.get(MATCH_LIMIT) {
            None => Some(1),
            Some(plist::Value::String(limit)) if limit == MATCH_LIMIT_ONE => Some(1),
            Some(plist::Value::String(limit)) if limit == MATCH_LIMIT_ALL => None,
            Some(plist::Value::Integer(limit)) => Some(
                limit
                    .as_unsigned()
                    .and_then(|limit| usize::try_from(limit).ok())
                    .filter(|&limit| limit > 0)
                    .ok_or(ERR_SEC_PARAM)?,
            ),
            Some(_) => return Err(ERR_SEC_PARAM),
        };
        if flag(dictionary, RETURN_PERSISTENT_REF)?
            || dictionary.contains_key(VALUE_PERSISTENT_REF)
            || dictionary.contains_key(VALUE_REF)
        {
            return Err(ERR_SEC_UNIMPLEMENTED);
        }
        // Password items have no item reference; iOS ignores the request.
        flag(dictionary, RETURN_REF)?;
        Ok(Self {
            class: class.to_owned(),
            attributes,
            return_data: flag(dictionary, RETURN_DATA)?,
            return_attributes: flag(dictionary, RETURN_ATTRIBUTES)?,
            limit,
        })
    }
}

impl Keychain {
    /// An empty keychain for an app with these access groups, default first.
    pub fn new(groups: Vec<String>) -> Self {
        assert!(!groups.is_empty(), "an app has at least one access group");
        Self {
            groups,
            items: Vec::new(),
            loaded: false,
        }
    }

    fn load(&mut self, container: &Container) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        let Some(stored) = container
            .read_private(KEYCHAIN_FILE)
            .and_then(|bytes| plist::Value::from_reader(std::io::Cursor::new(bytes)).ok())
            .and_then(plist::Value::into_dictionary)
        else {
            return;
        };
        if stored
            .get("version")
            .and_then(plist::Value::as_unsigned_integer)
            != Some(FORMAT_VERSION)
        {
            eprintln!("[ycode] Ignoring a keychain saved in an unknown format.");
            return;
        }
        if let Some(plist::Value::Array(items)) = stored.get("items") {
            self.items = items
                .iter()
                .filter_map(|item| item.as_dictionary().cloned())
                .take(MAX_ITEMS)
                .collect();
        }
    }

    fn save(&self, container: &mut Container) -> i32 {
        let mut stored = plist::Dictionary::new();
        stored.insert("version".into(), FORMAT_VERSION.into());
        stored.insert(
            "items".into(),
            plist::Value::Array(
                self.items
                    .iter()
                    .cloned()
                    .map(plist::Value::Dictionary)
                    .collect(),
            ),
        );
        let mut bytes = Vec::new();
        if plist::Value::Dictionary(stored)
            .to_writer_binary(&mut bytes)
            .is_err()
            || container.write_private(KEYCHAIN_FILE, &bytes).is_err()
        {
            return ERR_SEC_IO;
        }
        ERR_SEC_SUCCESS
    }

    /// Checks a query's access group against the app's.
    fn check_group(&self, attributes: &plist::Dictionary) -> Result<(), i32> {
        match attributes.get(ACCESS_GROUP) {
            None => Ok(()),
            Some(plist::Value::String(group)) if self.groups.contains(group) => Ok(()),
            Some(plist::Value::String(_)) => Err(ERR_SEC_MISSING_ENTITLEMENT),
            Some(_) => Err(ERR_SEC_PARAM),
        }
    }

    fn matches(query: &Query, item: &plist::Dictionary) -> bool {
        if item.get(CLASS).and_then(plist::Value::as_string) != Some(&query.class) {
            return false;
        }
        let synchronizable = query.attributes.get(SYNCHRONIZABLE);
        if synchronizable.is_none() && item.get(SYNCHRONIZABLE) == Some(&true.into()) {
            return false;
        }
        query.attributes.iter().all(|(key, value)| {
            (key == SYNCHRONIZABLE && value.as_string() == Some(SYNCHRONIZABLE_ANY))
                || item.get(key) == Some(value)
                || (key == SYNCHRONIZABLE && *value == false.into() && item.get(key).is_none())
        })
    }

    fn matching(&self, query: &Query) -> Vec<usize> {
        (0..self.items.len())
            .filter(|&index| Self::matches(query, &self.items[index]))
            .collect()
    }

    fn primary_key(item: &plist::Dictionary) -> Vec<Option<plist::Value>> {
        let class = item.get(CLASS).and_then(plist::Value::as_string);
        let fields: &[&str] = if class == Some(CLASS_INTERNET_PASSWORD) {
            &INTERNET_PRIMARY_KEY
        } else {
            &GENERIC_PRIMARY_KEY
        };
        std::iter::once(CLASS)
            .chain(fields.iter().copied())
            .map(|field| item.get(field).cloned())
            .collect()
    }

    fn is_duplicate(&self, item: &plist::Dictionary, ignore: &[usize]) -> bool {
        let key = Self::primary_key(item);
        self.items
            .iter()
            .enumerate()
            .any(|(index, other)| !ignore.contains(&index) && Self::primary_key(other) == key)
    }

    fn result(query: &Query, item: &plist::Dictionary) -> Option<plist::Value> {
        let data = item
            .get(VALUE_DATA)
            .cloned()
            .unwrap_or_else(|| plist::Value::Data(Vec::new()));
        if query.return_attributes {
            let mut attributes = item.clone();
            attributes.remove(VALUE_DATA);
            if query.return_data {
                attributes.insert(VALUE_DATA.into(), data);
            }
            Some(plist::Value::Dictionary(attributes))
        } else if query.return_data {
            Some(data)
        } else {
            None
        }
    }

    fn results(query: &Query, items: &[&plist::Dictionary]) -> Option<plist::Value> {
        if !query.return_data && !query.return_attributes {
            return None;
        }
        if query.limit == Some(1) {
            return items.first().and_then(|item| Self::result(query, item));
        }
        Some(plist::Value::Array(
            items
                .iter()
                .take(query.limit.unwrap_or(usize::MAX))
                .filter_map(|item| Self::result(query, item))
                .collect(),
        ))
    }

    /// `SecItemAdd`: stores a new item built from the query's attributes and
    /// `kSecValueData`.
    pub fn add(&mut self, container: &mut Container, dictionary: &plist::Dictionary) -> Reply {
        self.load(container);
        let result = (|| {
            let query = Query::parse(dictionary)?;
            if CLASS_OTHER.contains(&query.class.as_str()) {
                return Err(ERR_SEC_UNIMPLEMENTED);
            }
            self.check_group(&query.attributes)?;
            let mut item = query.attributes.clone();
            item.insert(CLASS.into(), query.class.clone().into());
            match item.get(SYNCHRONIZABLE) {
                Some(plist::Value::String(_)) => return Err(ERR_SEC_PARAM),
                Some(_) => {}
                None => {
                    item.insert(SYNCHRONIZABLE.into(), false.into());
                }
            }
            if !item.contains_key(ACCESS_GROUP) {
                item.insert(ACCESS_GROUP.into(), self.groups[0].clone().into());
            }
            if !item.contains_key(ACCESSIBLE) {
                item.insert(ACCESSIBLE.into(), ACCESSIBLE_WHEN_UNLOCKED.into());
            }
            match dictionary.get(VALUE_DATA) {
                Some(plist::Value::Data(bytes)) if bytes.len() <= MAX_VALUE_BYTES => {
                    item.insert(VALUE_DATA.into(), plist::Value::Data(bytes.clone()));
                }
                Some(_) => return Err(ERR_SEC_PARAM),
                None => {}
            }
            if self.is_duplicate(&item, &[]) {
                return Err(ERR_SEC_DUPLICATE_ITEM);
            }
            if self.items.len() >= MAX_ITEMS {
                return Err(ERR_SEC_IO);
            }
            let result = Self::results(&query, &[&item]);
            self.items.push(item);
            match self.save(container) {
                ERR_SEC_SUCCESS => Ok(result),
                status => Err(status),
            }
        })();
        match result {
            Ok(result) => Reply {
                status: ERR_SEC_SUCCESS,
                result,
            },
            Err(status) => Reply::status(status),
        }
    }

    /// `SecItemCopyMatching`.
    pub fn copy_matching(
        &mut self,
        container: &Container,
        dictionary: &plist::Dictionary,
    ) -> Reply {
        self.load(container);
        let query = match Query::parse(dictionary) {
            Ok(query) => query,
            Err(status) => return Reply::status(status),
        };
        if let Err(status) = self.check_group(&query.attributes) {
            return Reply::status(status);
        }
        let found: Vec<&plist::Dictionary> = self
            .matching(&query)
            .into_iter()
            .map(|index| &self.items[index])
            .collect();
        if found.is_empty() {
            return Reply::status(ERR_SEC_ITEM_NOT_FOUND);
        }
        Reply {
            status: ERR_SEC_SUCCESS,
            result: Self::results(&query, &found),
        }
    }

    /// `SecItemUpdate`: applies `changes` (attributes and `kSecValueData`) to every
    /// item the query matches. The query's return and limit options are ignored.
    pub fn update(
        &mut self,
        container: &mut Container,
        dictionary: &plist::Dictionary,
        changes: &plist::Dictionary,
    ) -> i32 {
        self.load(container);
        let result = (|| {
            let query = Query::parse(dictionary)?;
            self.check_group(&query.attributes)?;
            if changes.keys().any(|key| {
                key == CLASS || (is_option(key) && key != VALUE_DATA && key != USE_DATA_PROTECTION)
            }) {
                return Err(ERR_SEC_PARAM);
            }
            let mut normalized = plist::Dictionary::new();
            for (key, value) in changes {
                if key == VALUE_DATA {
                    if !matches!(value, plist::Value::Data(bytes) if bytes.len() <= MAX_VALUE_BYTES)
                    {
                        return Err(ERR_SEC_PARAM);
                    }
                    normalized.insert(key.clone(), value.clone());
                } else if key != USE_DATA_PROTECTION {
                    let value = normalize(key, value)?;
                    if key == SYNCHRONIZABLE && value.as_string().is_some() {
                        return Err(ERR_SEC_PARAM);
                    }
                    normalized.insert(key.clone(), value);
                }
            }
            self.check_group(&normalized)?;
            let matched = self.matching(&query);
            if matched.is_empty() {
                return Err(ERR_SEC_ITEM_NOT_FOUND);
            }
            let mut updated = Vec::with_capacity(matched.len());
            for &index in &matched {
                let mut item = self.items[index].clone();
                for (key, value) in &normalized {
                    item.insert(key.clone(), value.clone());
                }
                if self.is_duplicate(&item, &matched)
                    || updated
                        .iter()
                        .any(|(_, other)| Self::primary_key(other) == Self::primary_key(&item))
                {
                    return Err(ERR_SEC_DUPLICATE_ITEM);
                }
                updated.push((index, item));
            }
            for (index, item) in updated {
                self.items[index] = item;
            }
            Ok(())
        })();
        match result {
            Ok(()) => self.save(container),
            Err(status) => status,
        }
    }

    /// `SecItemDelete`: removes every item the query matches.
    pub fn delete(&mut self, container: &mut Container, dictionary: &plist::Dictionary) -> i32 {
        self.load(container);
        let query = match Query::parse(dictionary) {
            Ok(query) => query,
            Err(status) => return status,
        };
        if let Err(status) = self.check_group(&query.attributes) {
            return status;
        }
        let matched = self.matching(&query);
        if matched.is_empty() {
            return ERR_SEC_ITEM_NOT_FOUND;
        }
        let mut index = 0;
        self.items.retain(|_| {
            index += 1;
            !matched.contains(&(index - 1))
        });
        self.save(container)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GROUP: &str = "FAKETEAMID.dev.ycode.fixture";

    fn query(entries: &[(&str, plist::Value)]) -> plist::Dictionary {
        let mut dictionary = plist::Dictionary::new();
        dictionary.insert(CLASS.into(), CLASS_GENERIC_PASSWORD.into());
        for (key, value) in entries {
            dictionary.insert((*key).into(), value.clone());
        }
        dictionary
    }

    fn data(text: &str) -> plist::Value {
        plist::Value::Data(text.as_bytes().to_vec())
    }

    fn keychain() -> Keychain {
        Keychain::new(vec![GROUP.into(), "group.dev.ycode.shared".into()])
    }

    #[test]
    fn items_round_trip_with_os_status_codes() {
        let mut container = Container::new();
        let mut keychain = keychain();
        let account = ("acct", plist::Value::from("token"));
        let service = ("svce", plist::Value::from("service"));
        let lookup = query(&[account.clone(), service.clone(), ("r_Data", true.into())]);
        assert_eq!(
            keychain.copy_matching(&container, &lookup).status,
            ERR_SEC_ITEM_NOT_FOUND
        );
        let add = query(&[account.clone(), service.clone(), ("v_Data", data("first"))]);
        assert_eq!(keychain.add(&mut container, &add).status, ERR_SEC_SUCCESS);
        assert_eq!(
            keychain.add(&mut container, &add).status,
            ERR_SEC_DUPLICATE_ITEM
        );
        assert_eq!(
            keychain.copy_matching(&container, &lookup),
            Reply {
                status: ERR_SEC_SUCCESS,
                result: Some(data("first")),
            }
        );

        let mut changes = plist::Dictionary::new();
        changes.insert("v_Data".into(), data("second"));
        assert_eq!(
            keychain.update(&mut container, &lookup, &changes),
            ERR_SEC_SUCCESS
        );
        assert_eq!(
            keychain.copy_matching(&container, &lookup).result,
            Some(data("second"))
        );
        let other = query(&[("acct", "other".into())]);
        assert_eq!(
            keychain.update(&mut container, &other, &changes),
            ERR_SEC_ITEM_NOT_FOUND
        );
        let mut bad = changes.clone();
        bad.insert("class".into(), "inet".into());
        assert_eq!(
            keychain.update(&mut container, &lookup, &bad),
            ERR_SEC_PARAM
        );

        assert_eq!(keychain.delete(&mut container, &lookup), ERR_SEC_SUCCESS);
        assert_eq!(
            keychain.delete(&mut container, &lookup),
            ERR_SEC_ITEM_NOT_FOUND
        );
        assert_eq!(
            keychain
                .copy_matching(&container, &plist::Dictionary::new())
                .status,
            ERR_SEC_PARAM
        );
        assert_eq!(
            keychain
                .add(&mut container, &query(&[("r_PersistentRef", true.into())]))
                .status,
            ERR_SEC_UNIMPLEMENTED
        );
    }

    #[test]
    fn match_limits_and_attribute_returns() {
        let mut container = Container::new();
        let mut keychain = keychain();
        for (account, value) in [("a", "1"), ("b", "2"), ("c", "3")] {
            let add = query(&[
                ("acct", account.into()),
                ("svce", "s".into()),
                ("v_Data", data(value)),
            ]);
            assert_eq!(keychain.add(&mut container, &add).status, ERR_SEC_SUCCESS);
        }
        // An item of another service stays out of the search.
        let add = query(&[("acct", "a".into()), ("svce", "t".into())]);
        assert_eq!(keychain.add(&mut container, &add).status, ERR_SEC_SUCCESS);

        let all = query(&[
            ("svce", "s".into()),
            ("m_Limit", "m_LimitAll".into()),
            ("r_Attributes", true.into()),
            ("r_Data", true.into()),
        ]);
        let Some(plist::Value::Array(items)) = keychain.copy_matching(&container, &all).result
        else {
            panic!("expected an array of attribute dictionaries");
        };
        assert_eq!(items.len(), 3);
        let first = items[0].as_dictionary().unwrap();
        assert_eq!(first.get("acct"), Some(&"a".into()));
        assert_eq!(first.get("v_Data"), Some(&data("1")));
        assert_eq!(first.get("pdmn"), Some(&"ak".into()));
        assert_eq!(first.get("agrp"), Some(&GROUP.into()));
        assert_eq!(first.get("sync"), Some(&false.into()));
        assert_eq!(first.get("class"), Some(&"genp".into()));

        // Attributes alone leave out the data; data alone with a limit is an array.
        let attributes = query(&[("acct", "b".into()), ("r_Attributes", true.into())]);
        let result = keychain
            .copy_matching(&container, &attributes)
            .result
            .unwrap();
        assert!(result.as_dictionary().unwrap().get("v_Data").is_none());
        let two = query(&[
            ("svce", "s".into()),
            ("m_Limit", 2.into()),
            ("r_Data", true.into()),
        ]);
        assert_eq!(
            keychain.copy_matching(&container, &two).result,
            Some(plist::Value::Array(vec![data("1"), data("2")]))
        );
        // Without return keys a search only reports whether something matched.
        let exists = query(&[("acct", "c".into())]);
        assert_eq!(
            keychain.copy_matching(&container, &exists),
            Reply {
                status: ERR_SEC_SUCCESS,
                result: None,
            }
        );
        assert_eq!(
            keychain
                .copy_matching(&container, &query(&[("m_Limit", "many".into())]))
                .status,
            ERR_SEC_PARAM
        );
        assert_eq!(
            keychain.delete(&mut container, &query(&[("svce", "s".into())])),
            0
        );
        assert_eq!(keychain.items.len(), 1);
    }

    #[test]
    fn synchronizable_accessibility_and_access_groups_scope_items() {
        let mut container = Container::new();
        let mut keychain = keychain();
        let synced = query(&[
            ("acct", "k".into()),
            ("sync", true.into()),
            ("pdmn", "ck".into()),
            ("v_Data", data("cloud")),
        ]);
        assert_eq!(keychain.add(&mut container, &synced).status, 0);
        // The same account without synchronization is a different item.
        let local = query(&[
            ("acct", "k".into()),
            ("sync", 0.into()),
            ("v_Data", data("local")),
        ]);
        assert_eq!(keychain.add(&mut container, &local).status, 0);

        let read = |sync: Option<plist::Value>| {
            let mut entries = vec![
                ("acct", "k".into()),
                ("r_Data", true.into()),
                ("m_Limit", "m_LimitAll".into()),
            ];
            if let Some(sync) = sync {
                entries.push(("sync", sync));
            }
            query(&entries)
        };
        assert_eq!(
            keychain.copy_matching(&container, &read(None)).result,
            Some(plist::Value::Array(vec![data("local")]))
        );
        assert_eq!(
            keychain
                .copy_matching(&container, &read(Some(true.into())))
                .result,
            Some(plist::Value::Array(vec![data("cloud")]))
        );
        assert_eq!(
            keychain
                .copy_matching(&container, &read(Some("syna".into())))
                .result,
            Some(plist::Value::Array(vec![data("cloud"), data("local")]))
        );
        // Accessibility matches as an attribute.
        let after_unlock = query(&[
            ("acct", "k".into()),
            ("sync", "syna".into()),
            ("pdmn", "ck".into()),
        ]);
        assert_eq!(keychain.copy_matching(&container, &after_unlock).status, 0);
        let bad_accessibility = query(&[("acct", "x".into()), ("pdmn", "never".into())]);
        assert_eq!(
            keychain.add(&mut container, &bad_accessibility).status,
            ERR_SEC_PARAM
        );

        // A second entitled group holds its own item; unknown groups are refused.
        let shared = query(&[
            ("acct", "k".into()),
            ("agrp", "group.dev.ycode.shared".into()),
            ("v_Data", data("shared")),
        ]);
        assert_eq!(keychain.add(&mut container, &shared).status, 0);
        let only_shared = query(&[
            ("acct", "k".into()),
            ("agrp", "group.dev.ycode.shared".into()),
            ("r_Data", true.into()),
        ]);
        assert_eq!(
            keychain.copy_matching(&container, &only_shared).result,
            Some(data("shared"))
        );
        let foreign = query(&[("acct", "k".into()), ("agrp", "other.team.app".into())]);
        assert_eq!(
            keychain.copy_matching(&container, &foreign).status,
            ERR_SEC_MISSING_ENTITLEMENT
        );
        assert_eq!(
            keychain.add(&mut container, &foreign).status,
            ERR_SEC_MISSING_ENTITLEMENT
        );
        // Moving the local item into the shared group collides with the shared item.
        let mut move_group = plist::Dictionary::new();
        move_group.insert("agrp".into(), "group.dev.ycode.shared".into());
        assert_eq!(
            keychain.update(&mut container, &query(&[("acct", "k".into())]), &move_group),
            ERR_SEC_DUPLICATE_ITEM
        );
    }

    #[test]
    fn the_keychain_persists_in_the_private_container_area() {
        let mut container = Container::new();
        let mut keychain = keychain();
        let add = query(&[("acct", "launches".into()), ("v_Data", data("1"))]);
        assert_eq!(keychain.add(&mut container, &add).status, 0);
        assert!(
            container
                .read_private(KEYCHAIN_FILE)
                .unwrap()
                .starts_with(b"bplist00")
        );
        // The app's own files never include the keychain.
        assert!(
            container
                .children("/home/ycode")
                .iter()
                .all(|(name, ..)| !name.contains("keychain"))
        );

        let mut restarted = Keychain::new(vec![GROUP.into()]);
        let lookup = query(&[("acct", "launches".into()), ("r_Data", true.into())]);
        assert_eq!(
            restarted.copy_matching(&container, &lookup).result,
            Some(data("1"))
        );
        let mut fresh = Keychain::new(vec![GROUP.into()]);
        assert_eq!(
            fresh.copy_matching(&Container::new(), &lookup).status,
            ERR_SEC_ITEM_NOT_FOUND
        );
    }

    /// Guest objects as property list values, at addresses from 0x1000.
    #[derive(Default)]
    struct FakeGuest {
        objects: Vec<plist::Value>,
        stored: Vec<(u64, u64)>,
    }

    impl FakeGuest {
        fn add(&mut self, value: plist::Value) -> u64 {
            self.objects.push(value);
            0x1000 * self.objects.len() as u64
        }

        fn get(&self, object: u64) -> Option<&plist::Value> {
            self.objects
                .get(usize::try_from(object / 0x1000).ok()?.checked_sub(1)?)
        }
    }

    impl SecurityGuest for FakeGuest {
        fn dictionary(&self, object: u64) -> Option<plist::Dictionary> {
            self.get(object)?.as_dictionary().cloned()
        }

        fn object(&mut self, value: &plist::Value) -> Result<u64, String> {
            Ok(self.add(value.clone()))
        }

        fn store_pointer(&mut self, address: u64, value: u64) -> Result<(), String> {
            self.stored.push((address, value));
            Ok(())
        }
    }

    #[test]
    fn security_functions_convert_arguments_and_results() {
        let mut container = Container::new();
        let mut keychain = keychain();
        let mut guest = FakeGuest::default();
        let mut run = |name: &str, args: [u64; 2], guest: &mut FakeGuest| {
            call(name, args, guest, &mut keychain, &mut container).unwrap()
        };
        let add = guest.add(query(&[("acct", "a".into()), ("v_Data", data("1"))]).into());
        assert_eq!(run("_SecItemAdd", [add, 0], &mut guest), 0);
        assert_eq!(
            run("_SecItemAdd", [add, 0], &mut guest),
            u64::from(ERR_SEC_DUPLICATE_ITEM as u32)
        );
        let read = guest.add(query(&[("acct", "a".into()), ("r_Data", true.into())]).into());
        assert_eq!(run("_SecItemCopyMatching", [read, 0xbeef], &mut guest), 0);
        let (address, object) = *guest.stored.last().unwrap();
        assert_eq!(address, 0xbeef);
        assert_eq!(guest.get(object), Some(&data("1")));
        // No out parameter: only the status.
        assert_eq!(run("_SecItemCopyMatching", [read, 0], &mut guest), 0);
        assert_eq!(guest.stored.len(), 1);

        let mut changes = plist::Dictionary::new();
        changes.insert("v_Data".into(), data("2"));
        let changes = guest.add(changes.into());
        assert_eq!(run("_SecItemUpdate", [read, changes], &mut guest), 0);
        assert_eq!(
            run("_SecItemUpdate", [read, 0], &mut guest),
            u64::from(ERR_SEC_PARAM as u32)
        );
        assert_eq!(run("_SecItemDelete", [read, 0], &mut guest), 0);
        assert_eq!(
            run("_SecItemDelete", [read, 0], &mut guest),
            u64::from(ERR_SEC_ITEM_NOT_FOUND as u32)
        );
        // A query that is not a property list dictionary is a parameter error.
        let number = guest.add(1.into());
        assert_eq!(
            run("_SecItemDelete", [number, 0], &mut guest),
            u64::from(ERR_SEC_PARAM as u32)
        );
        assert_eq!(
            run("_SecItemCopyMatching", [0, 0], &mut guest),
            u64::from(ERR_SEC_PARAM as u32)
        );

        let message = run(
            "_SecCopyErrorMessageString",
            [u64::from(ERR_SEC_DUPLICATE_ITEM as u32), 0],
            &mut guest,
        );
        assert_eq!(
            guest.get(message).and_then(plist::Value::as_string),
            error_message(ERR_SEC_DUPLICATE_ITEM)
        );
        assert_eq!(run("_SecCopyErrorMessageString", [12345, 0], &mut guest), 0);
    }

    #[test]
    fn access_groups_come_from_entitlements() {
        assert_eq!(access_groups("dev.ycode.app", None), ["dev.ycode.app"]);
        let mut entitlements = plist::Dictionary::new();
        entitlements.insert(
            "application-identifier".into(),
            "FAKETEAMID.dev.ycode.app".into(),
        );
        assert_eq!(
            access_groups("dev.ycode.app", Some(&entitlements)),
            ["FAKETEAMID.dev.ycode.app"]
        );
        entitlements.insert(
            "keychain-access-groups".into(),
            plist::Value::Array(vec!["TEAM.shared".into()]),
        );
        entitlements.insert(
            "com.apple.security.application-groups".into(),
            plist::Value::Array(vec!["group.dev.ycode".into()]),
        );
        assert_eq!(
            access_groups("dev.ycode.app", Some(&entitlements)),
            ["TEAM.shared", "FAKETEAMID.dev.ycode.app", "group.dev.ycode"]
        );
        assert_eq!(
            error_message(ERR_SEC_ITEM_NOT_FOUND).map(str::len),
            Some(54)
        );
        assert_eq!(error_message(1), None);
    }

    #[test]
    fn entitlements_are_read_from_the_text_section() {
        let xml = b"<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>application-identifier</key><string>FAKETEAMID.dev.ycode.app</string></dict></plist>";
        let mut image = vec![0_u8; 32 + 72 + 80];
        image[..4].copy_from_slice(&0xfeed_facf_u32.to_le_bytes());
        image[16..20].copy_from_slice(&1_u32.to_le_bytes());
        image[32..36].copy_from_slice(&0x19_u32.to_le_bytes());
        image[36..40].copy_from_slice(&(72_u32 + 80).to_le_bytes());
        image[40..46].copy_from_slice(b"__TEXT");
        image[96..100].copy_from_slice(&1_u32.to_le_bytes());
        let section = 32 + 72;
        image[section..section + 14].copy_from_slice(b"__entitlements");
        image[section + 40..section + 48].copy_from_slice(&(xml.len() as u64).to_le_bytes());
        let offset = image.len() as u32;
        image[section + 48..section + 52].copy_from_slice(&offset.to_le_bytes());
        image.extend_from_slice(xml);
        let entitlements = embedded_entitlements(&image).unwrap();
        assert_eq!(
            entitlements.get("application-identifier"),
            Some(&"FAKETEAMID.dev.ycode.app".into())
        );
        assert!(embedded_entitlements(&image[..40]).is_none());
    }
}
