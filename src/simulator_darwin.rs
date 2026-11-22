//! Portable Darwin runtime tables and bounded guest heap allocation.

use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

pub const RUNE_LOCALE_SIZE: usize = 3208;
const MAX_OPEN_FILE_BYTES: usize = 128 * 1024 * 1024;

/// Synthetic Foundation/UIKit classes supplied by the compatibility runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u64)]
pub enum SyntheticClass {
    NsObject = 0,
    UiResponder = 1,
    NsString = 2,
    NsFileManager = 3,
    NsUrl = 4,
    NsNumber = 5,
    NsBundle = 6,
    NsDictionary = 7,
    NsNotificationCenter = 8,
    NsPointerArray = 9,
    UiApplication = 10,
    NsArray = 11,
    UiViewController = 12,
    UiView = 13,
    UiWindow = 14,
    NsProcessInfo = 15,
    UiScreen = 16,
    NsMutableDictionary = 17,
    NsMutableArray = 18,
    NsAssertionHandler = 19,
    NsMutableSet = 20,
    CaLayer = 21,
    CfRunLoop = 22,
    CfRunLoopTimer = 23,
    NsThread = 24,
    CaDisplayLink = 25,
    NsRunLoop = 26,
    CtFontCollection = 27,
    CtFontDescriptor = 28,
    NsLocale = 29,
    NsJsonSerialization = 30,
    NsData = 31,
    NsNull = 32,
    UiStoryboard = 33,
    UiScrollView = 34,
    UiColor = 35,
    CtFont = 36,
}

impl SyntheticClass {
    pub fn from_symbol(symbol: &str) -> Option<Self> {
        match symbol {
            "_OBJC_CLASS_$_NSObject" => Some(Self::NsObject),
            "_OBJC_CLASS_$_UIResponder" => Some(Self::UiResponder),
            "_OBJC_CLASS_$_NSString" => Some(Self::NsString),
            "_OBJC_CLASS_$_NSFileManager" => Some(Self::NsFileManager),
            "_OBJC_CLASS_$_NSURL" => Some(Self::NsUrl),
            "_OBJC_CLASS_$_NSNumber" => Some(Self::NsNumber),
            "_OBJC_CLASS_$_NSBundle" => Some(Self::NsBundle),
            "_OBJC_CLASS_$_NSDictionary" => Some(Self::NsDictionary),
            "_OBJC_CLASS_$_NSNotificationCenter" => Some(Self::NsNotificationCenter),
            "_OBJC_CLASS_$_NSPointerArray" => Some(Self::NsPointerArray),
            "_OBJC_CLASS_$_UIApplication" => Some(Self::UiApplication),
            "_OBJC_CLASS_$_NSArray" => Some(Self::NsArray),
            "_OBJC_CLASS_$_UIViewController" => Some(Self::UiViewController),
            "_OBJC_CLASS_$_UIView" => Some(Self::UiView),
            "_OBJC_CLASS_$_UIWindow" => Some(Self::UiWindow),
            "_OBJC_CLASS_$_NSProcessInfo" => Some(Self::NsProcessInfo),
            "_OBJC_CLASS_$_UIScreen" => Some(Self::UiScreen),
            "_OBJC_CLASS_$_NSMutableDictionary" => Some(Self::NsMutableDictionary),
            "_OBJC_CLASS_$_NSMutableArray" => Some(Self::NsMutableArray),
            "_OBJC_CLASS_$_NSAssertionHandler" => Some(Self::NsAssertionHandler),
            "_OBJC_CLASS_$_NSMutableSet" => Some(Self::NsMutableSet),
            "_OBJC_CLASS_$_CALayer" | "_OBJC_CLASS_$_CAMetalLayer" => Some(Self::CaLayer),
            "_OBJC_CLASS_$_NSThread" => Some(Self::NsThread),
            "_OBJC_CLASS_$_CADisplayLink" => Some(Self::CaDisplayLink),
            "_OBJC_CLASS_$_NSRunLoop" => Some(Self::NsRunLoop),
            "_OBJC_CLASS_$_NSLocale" => Some(Self::NsLocale),
            "_OBJC_CLASS_$_NSJSONSerialization" => Some(Self::NsJsonSerialization),
            "_OBJC_CLASS_$_NSData" => Some(Self::NsData),
            "_OBJC_CLASS_$_NSNull" => Some(Self::NsNull),
            "_OBJC_CLASS_$_UIStoryboard" => Some(Self::UiStoryboard),
            "_OBJC_CLASS_$_UIScrollView" => Some(Self::UiScrollView),
            "_OBJC_CLASS_$_UIColor" => Some(Self::UiColor),
            _ => None,
        }
    }

    pub fn address(self, base: u64) -> u64 {
        base + (self as u64) * 16
    }

    pub fn from_address(address: u64, base: u64) -> Option<Self> {
        let offset = address.checked_sub(base)?;
        if !offset.is_multiple_of(16) {
            return None;
        }
        match offset / 16 {
            0 => Some(Self::NsObject),
            1 => Some(Self::UiResponder),
            2 => Some(Self::NsString),
            3 => Some(Self::NsFileManager),
            4 => Some(Self::NsUrl),
            5 => Some(Self::NsNumber),
            6 => Some(Self::NsBundle),
            7 => Some(Self::NsDictionary),
            8 => Some(Self::NsNotificationCenter),
            9 => Some(Self::NsPointerArray),
            10 => Some(Self::UiApplication),
            11 => Some(Self::NsArray),
            12 => Some(Self::UiViewController),
            13 => Some(Self::UiView),
            14 => Some(Self::UiWindow),
            15 => Some(Self::NsProcessInfo),
            16 => Some(Self::UiScreen),
            17 => Some(Self::NsMutableDictionary),
            18 => Some(Self::NsMutableArray),
            19 => Some(Self::NsAssertionHandler),
            20 => Some(Self::NsMutableSet),
            21 => Some(Self::CaLayer),
            22 => Some(Self::CfRunLoop),
            23 => Some(Self::CfRunLoopTimer),
            24 => Some(Self::NsThread),
            25 => Some(Self::CaDisplayLink),
            26 => Some(Self::NsRunLoop),
            27 => Some(Self::CtFontCollection),
            28 => Some(Self::CtFontDescriptor),
            29 => Some(Self::NsLocale),
            30 => Some(Self::NsJsonSerialization),
            31 => Some(Self::NsData),
            32 => Some(Self::NsNull),
            33 => Some(Self::UiStoryboard),
            34 => Some(Self::UiScrollView),
            35 => Some(Self::UiColor),
            36 => Some(Self::CtFont),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ScrollViewProperties {
    pub size: [u64; 2],
    pub offset: [u64; 2],
    pub delegate: u64,
}

/// Payload for a synthetic Foundation/UIKit object instance.
#[derive(Clone, Debug)]
pub enum SyntheticObjectKind {
    FileManager,
    Url {
        path: Vec<u8>,
    },
    NumberBool(bool),
    NumberInt(i64),
    NumberFloat(f64),
    Data {
        address: u64,
        length: usize,
    },
    Null,
    Bundle {
        dir: Option<PathBuf>,
        info: Option<plist::Dictionary>,
    },
    Dictionary {
        entries: plist::Dictionary,
    },
    MutableDictionary {
        entries: BTreeMap<Vec<u8>, u64>,
    },
    CfDictionary {
        entries: Vec<(u64, u64)>,
        retains_keys: bool,
        retains_values: bool,
    },
    MutableSet {
        items: Vec<u64>,
    },
    Layer,
    View {
        frame: [u64; 4],
        bounds: [u64; 4],
        layer: Option<u64>,
        autoresizing_mask: u64,
        background_color: u64,
        scroll: Option<ScrollViewProperties>,
    },
    Color,
    ViewController {
        view: u64,
    },
    Storyboard {
        root_class: String,
    },
    FontCollection,
    FontDescriptor {
        index: usize,
    },
    FontAttributes {
        family: Option<Vec<u8>>,
        postscript_name: Option<Vec<u8>>,
        variations: BTreeMap<u32, f64>,
    },
    Font {
        index: usize,
        size: f64,
        variations: BTreeMap<u32, f64>,
    },
    DisplayLink {
        target: u64,
        selector: u64,
        run_loop: Option<u64>,
        paused: bool,
        invalidated: bool,
        preferred_fps: u64,
        timestamp_ns: u64,
    },
    RunLoop,
    RunLoopTimer {
        callout: u64,
        info: u64,
        deadline: Option<u64>,
        interval: Option<u64>,
        valid: bool,
    },
    Thread {
        tid: usize,
    },
    NotificationCenter,
    PointerArray {
        items: Vec<u64>,
    },
    Array {
        items: Vec<u64>,
    },
    Application,
    ProcessInfo,
    Locale {
        identifier: Vec<u8>,
    },
    Screen,
    AssertionHandler,
    PlainObject,
}

impl SyntheticObjectKind {
    pub fn class(&self) -> SyntheticClass {
        match self {
            Self::FileManager => SyntheticClass::NsFileManager,
            Self::Url { .. } => SyntheticClass::NsUrl,
            Self::NumberBool(_) | Self::NumberInt(_) | Self::NumberFloat(_) => {
                SyntheticClass::NsNumber
            }
            Self::Data { .. } => SyntheticClass::NsData,
            Self::Null => SyntheticClass::NsNull,
            Self::Bundle { .. } => SyntheticClass::NsBundle,
            Self::Dictionary { .. } => SyntheticClass::NsDictionary,
            Self::MutableDictionary { .. } | Self::CfDictionary { .. } => {
                SyntheticClass::NsMutableDictionary
            }
            Self::MutableSet { .. } => SyntheticClass::NsMutableSet,
            Self::FontCollection => SyntheticClass::CtFontCollection,
            Self::FontDescriptor { .. } | Self::FontAttributes { .. } => {
                SyntheticClass::CtFontDescriptor
            }
            Self::Font { .. } => SyntheticClass::CtFont,
            Self::Layer => SyntheticClass::CaLayer,
            Self::View {
                scroll: Some(_), ..
            } => SyntheticClass::UiScrollView,
            Self::View { .. } => SyntheticClass::UiView,
            Self::Color => SyntheticClass::UiColor,
            Self::ViewController { .. } => SyntheticClass::UiViewController,
            Self::Storyboard { .. } => SyntheticClass::UiStoryboard,
            Self::DisplayLink { .. } => SyntheticClass::CaDisplayLink,
            Self::RunLoop => SyntheticClass::CfRunLoop,
            Self::RunLoopTimer { .. } => SyntheticClass::CfRunLoopTimer,
            Self::Thread { .. } => SyntheticClass::NsThread,
            Self::NotificationCenter => SyntheticClass::NsNotificationCenter,
            Self::PointerArray { .. } => SyntheticClass::NsPointerArray,
            Self::Array { .. } => SyntheticClass::NsArray,
            Self::Application => SyntheticClass::UiApplication,
            Self::ProcessInfo => SyntheticClass::NsProcessInfo,
            Self::Locale { .. } => SyntheticClass::NsLocale,
            Self::Screen => SyntheticClass::UiScreen,
            Self::AssertionHandler => SyntheticClass::NsAssertionHandler,
            Self::PlainObject => SyntheticClass::NsObject,
        }
    }
}

pub fn load_bundle_info(dir: &Path) -> Option<plist::Dictionary> {
    plist::Value::from_file(dir.join("Info.plist"))
        .ok()
        .and_then(plist::Value::into_dictionary)
}

pub struct SyntheticObject {
    pub kind: SyntheticObjectKind,
    pub immortal: bool,
    pub refcount: usize,
}

#[allow(dead_code)]
pub struct NotificationObserver {
    pub observer: u64,
    pub selector: Vec<u8>,
    pub name: Vec<u8>,
    pub object: u64,
}

pub struct FoundationState {
    object_base: u64,
    next_id: u64,
    pub objects: BTreeMap<u64, SyntheticObject>,
    pub virtual_files: BTreeSet<Vec<u8>>,
    pub observers: Vec<NotificationObserver>,
    pub file_manager: Option<u64>,
    pub main_bundle: Option<u64>,
    pub notification_center: Option<u64>,
    pub shared_application: Option<u64>,
    pub process_info: Option<u64>,
    pub main_screen: Option<u64>,
    pub current_locale: Option<u64>,
    pub null: Option<u64>,
    pub white_color: Option<u64>,
}

impl FoundationState {
    pub fn new(object_base: u64) -> Self {
        Self {
            object_base,
            next_id: 1,
            objects: BTreeMap::new(),
            virtual_files: BTreeSet::new(),
            observers: Vec::new(),
            file_manager: None,
            main_bundle: None,
            notification_center: None,
            shared_application: None,
            process_info: None,
            main_screen: None,
            current_locale: None,
            null: None,
            white_color: None,
        }
    }

    pub fn alloc(&mut self, kind: SyntheticObjectKind, immortal: bool) -> Result<u64, String> {
        if self.next_id > 4096 {
            return Err("Synthetic Foundation object budget exceeded.".into());
        }
        let address = self.object_base + self.next_id * 16;
        self.next_id += 1;
        self.objects.insert(
            address,
            SyntheticObject {
                kind,
                immortal,
                refcount: 1,
            },
        );
        Ok(address)
    }

    pub fn singleton(
        &mut self,
        slot: fn(&mut Self) -> &mut Option<u64>,
        kind: SyntheticObjectKind,
    ) -> Result<u64, String> {
        if let Some(existing) = *slot(self) {
            return Ok(existing);
        }
        let address = self.alloc(kind, true)?;
        *slot(self) = Some(address);
        Ok(address)
    }

    pub fn alloc_view(&mut self, frame: [u64; 4], is_scroll_view: bool) -> Result<u64, String> {
        self.alloc(
            SyntheticObjectKind::View {
                frame,
                bounds: [0, 0, frame[2], frame[3]],
                layer: None,
                autoresizing_mask: 0,
                background_color: 0,
                scroll: is_scroll_view.then(ScrollViewProperties::default),
            },
            false,
        )
    }

    pub fn retain(&mut self, address: u64) -> bool {
        let Some(object) = self.objects.get_mut(&address) else {
            return false;
        };
        if !object.immortal {
            object.refcount = object.refcount.saturating_add(1);
        }
        true
    }

    pub fn release(&mut self, address: u64) -> bool {
        let Some(object) = self.objects.get_mut(&address) else {
            return false;
        };
        if !object.immortal {
            if object.refcount <= 1 {
                let children = match object.kind {
                    SyntheticObjectKind::View {
                        layer,
                        background_color,
                        ..
                    } => [layer.unwrap_or(0), background_color],
                    SyntheticObjectKind::ViewController { view } => [view, 0],
                    _ => [0, 0],
                };
                self.objects.remove(&address);
                for child in children.into_iter().filter(|&child| child != 0) {
                    self.release(child);
                }
            } else {
                object.refcount -= 1;
            }
        }
        true
    }
}

/// Global Foundation/UIKit constant pointer symbols backed by guest memory cells.
pub const SYNTHETIC_STRING_GLOBALS: &[(&str, &[u8])] = &[
    ("_NSLocaleLanguageCode", b"kCFLocaleLanguageCode"),
    ("_NSLocaleCountryCode", b"kCFLocaleCountryCode"),
    ("_NSLocaleScriptCode", b"kCFLocaleScriptCode"),
    ("_NSLocaleVariantCode", b"kCFLocaleVariantCode"),
    (
        "_NSCurrentLocaleDidChangeNotification",
        b"NSCurrentLocaleDidChangeNotification",
    ),
    (
        "_UIKeyboardWillShowNotification",
        b"UIKeyboardWillShowNotification",
    ),
    (
        "_UIKeyboardWillHideNotification",
        b"UIKeyboardWillHideNotification",
    ),
    (
        "_UIKeyboardWillChangeFrameNotification",
        b"UIKeyboardWillChangeFrameNotification",
    ),
    (
        "_UIKeyboardIsLocalUserInfoKey",
        b"UIKeyboardIsLocalUserInfoKey",
    ),
    (
        "_UIKeyboardFrameBeginUserInfoKey",
        b"UIKeyboardFrameBeginUserInfoKey",
    ),
    (
        "_UIKeyboardFrameEndUserInfoKey",
        b"UIKeyboardFrameEndUserInfoKey",
    ),
    (
        "_UIKeyboardAnimationDurationUserInfoKey",
        b"UIKeyboardAnimationDurationUserInfoKey",
    ),
    (
        "_NSURLIsExcludedFromBackupKey",
        b"NSURLIsExcludedFromBackupKey",
    ),
    (
        "_UIApplicationDidEnterBackgroundNotification",
        b"UIApplicationDidEnterBackgroundNotification",
    ),
    (
        "_UIApplicationWillEnterForegroundNotification",
        b"UIApplicationWillEnterForegroundNotification",
    ),
    (
        "_UIApplicationWillResignActiveNotification",
        b"UIApplicationWillResignActiveNotification",
    ),
    (
        "_UIApplicationDidBecomeActiveNotification",
        b"UIApplicationDidBecomeActiveNotification",
    ),
    (
        "_UIApplicationWillTerminateNotification",
        b"UIApplicationWillTerminateNotification",
    ),
    (
        "_UIApplicationDidReceiveMemoryWarningNotification",
        b"UIApplicationDidReceiveMemoryWarningNotification",
    ),
    (
        "_NSCurrentLocaleDidChangeNotification",
        b"NSCurrentLocaleDidChangeNotification",
    ),
    (
        "_UISceneWillEnterForegroundNotification",
        b"UISceneWillEnterForegroundNotification",
    ),
    (
        "_UISceneDidEnterBackgroundNotification",
        b"UISceneDidEnterBackgroundNotification",
    ),
    ("_kCTFontFamilyNameAttribute", b"NSFontFamilyAttribute"),
    ("_kCTFontFamilyNameKey", b"NSFontFamilyAttribute"),
    ("_kCTFontStyleNameAttribute", b"NSFontStyleNameAttribute"),
    ("_kCTFontFormatAttribute", b"NSFontFormatAttribute"),
    ("_kCTFontTraitsAttribute", b"NSFontTraitsAttribute"),
    ("_kCTFontWeightTrait", b"NSCTFontWeightTrait"),
    ("_kCTFontWidthTrait", b"NSCTFontWidthTrait"),
    ("_kCTFontSlantTrait", b"NSCTFontSlantTrait"),
    ("_kCTFontVariationAttribute", b"NSFontVariationAttribute"),
    (
        "_kCTFontVariationAxesAttribute",
        b"NSFontVariationAxesAttribute",
    ),
    (
        "_kCTFontVariationAxisIdentifierKey",
        b"CTFontVariationAxisIdentifier",
    ),
    (
        "_kCTFontVariationAxisDefaultValueKey",
        b"CTFontVariationAxisDefaultValue",
    ),
    (
        "_kCTFontVariationAxisMinimumValueKey",
        b"CTFontVariationAxisMinimumValue",
    ),
    (
        "_kCTFontVariationAxisMaximumValueKey",
        b"CTFontVariationAxisMaximumValue",
    ),
    (
        "_kCTFontDisplayNameAttribute",
        b"NSFontDisplayNameAttribute",
    ),
    ("_kCTFontNameAttribute", b"NSFontNameAttribute"),
    ("_NSRunLoopCommonModes", b"kCFRunLoopCommonModes"),
    ("_NSDefaultRunLoopMode", b"kCFRunLoopDefaultMode"),
    ("_kCFRunLoopCommonModes", b"kCFRunLoopCommonModes"),
    ("_kCFRunLoopDefaultMode", b"kCFRunLoopDefaultMode"),
];

const CTYPE_A: u32 = 0x0000_0100;
const CTYPE_C: u32 = 0x0000_0200;
const CTYPE_D: u32 = 0x0000_0400;
const CTYPE_G: u32 = 0x0000_0800;
const CTYPE_L: u32 = 0x0000_1000;
const CTYPE_P: u32 = 0x0000_2000;
const CTYPE_S: u32 = 0x0000_4000;
const CTYPE_U: u32 = 0x0000_8000;
const CTYPE_X: u32 = 0x0001_0000;
const CTYPE_B: u32 = 0x0002_0000;
const CTYPE_R: u32 = 0x0004_0000;

/// Execute Darwin `<math.h>` floating-point imports using ARM64 vector registers `d0`/`d1` (`s0`/`s1`).
pub fn is_math_symbol(name: &str) -> bool {
    matches!(
        name,
        "_sin"
            | "_cos"
            | "_tan"
            | "_asin"
            | "_acos"
            | "_atan"
            | "_atan2"
            | "_sinh"
            | "_cosh"
            | "_tanh"
            | "_asinh"
            | "_acosh"
            | "_atanh"
            | "_exp"
            | "_exp2"
            | "_log"
            | "_log2"
            | "_pow"
            | "_fmod"
            | "_hypot"
            | "_cbrt"
            | "_floor"
            | "_ceil"
            | "_round"
            | "_trunc"
            | "_sinf"
            | "_cosf"
            | "_tanf"
            | "_asinf"
            | "_acosf"
            | "_atan2f"
            | "_tanhf"
            | "_expf"
            | "_exp2f"
            | "_log2f"
            | "_powf"
            | "_fmodf"
            | "_hypotf"
            | "___sincos_stret"
            | "___sincosf_stret"
    )
}

pub fn call_math_import(name: &str, vectors: &mut [[u8; 16]; 32]) -> bool {
    let d0 = f64::from_le_bytes(vectors[0][..8].try_into().unwrap());
    let d1 = f64::from_le_bytes(vectors[1][..8].try_into().unwrap());
    let s0 = f32::from_le_bytes(vectors[0][..4].try_into().unwrap());
    let s1 = f32::from_le_bytes(vectors[1][..4].try_into().unwrap());
    match name {
        "___sincos_stret" => {
            let (s, c) = d0.sin_cos();
            vectors[0] = [0; 16];
            vectors[1] = [0; 16];
            vectors[0][..8].copy_from_slice(&s.to_le_bytes());
            vectors[1][..8].copy_from_slice(&c.to_le_bytes());
            true
        }
        "___sincosf_stret" => {
            let (s, c) = s0.sin_cos();
            vectors[0] = [0; 16];
            vectors[1] = [0; 16];
            vectors[0][..4].copy_from_slice(&s.to_le_bytes());
            vectors[1][..4].copy_from_slice(&c.to_le_bytes());
            true
        }
        _ => {
            let f64_res = match name {
                "_sin" => Some(d0.sin()),
                "_cos" => Some(d0.cos()),
                "_tan" => Some(d0.tan()),
                "_asin" => Some(d0.asin()),
                "_acos" => Some(d0.acos()),
                "_atan" => Some(d0.atan()),
                "_atan2" => Some(d0.atan2(d1)),
                "_sinh" => Some(d0.sinh()),
                "_cosh" => Some(d0.cosh()),
                "_tanh" => Some(d0.tanh()),
                "_asinh" => Some(d0.asinh()),
                "_acosh" => Some(d0.acosh()),
                "_atanh" => Some(d0.atanh()),
                "_exp" => Some(d0.exp()),
                "_exp2" => Some(d0.exp2()),
                "_log" => Some(d0.ln()),
                "_log2" => Some(d0.log2()),
                "_pow" => Some(d0.powf(d1)),
                "_fmod" => Some(d0 % d1),
                "_hypot" => Some(d0.hypot(d1)),
                "_cbrt" => Some(d0.cbrt()),
                "_floor" => Some(d0.floor()),
                "_ceil" => Some(d0.ceil()),
                "_round" => Some(d0.round()),
                "_trunc" => Some(d0.trunc()),
                _ => None,
            };
            if let Some(val) = f64_res {
                vectors[0] = [0; 16];
                vectors[0][..8].copy_from_slice(&val.to_le_bytes());
                return true;
            }
            let f32_res = match name {
                "_sinf" => Some(s0.sin()),
                "_cosf" => Some(s0.cos()),
                "_tanf" => Some(s0.tan()),
                "_asinf" => Some(s0.asin()),
                "_acosf" => Some(s0.acos()),
                "_atan2f" => Some(s0.atan2(s1)),
                "_tanhf" => Some(s0.tanh()),
                "_expf" => Some(s0.exp()),
                "_exp2f" => Some(s0.exp2()),
                "_log2f" => Some(s0.log2()),
                "_powf" => Some(s0.powf(s1)),
                "_fmodf" => Some(s0 % s1),
                "_hypotf" => Some(s0.hypot(s1)),
                _ => None,
            };
            if let Some(val) = f32_res {
                vectors[0] = [0; 16];
                vectors[0][..4].copy_from_slice(&val.to_le_bytes());
                return true;
            }
            false
        }
    }
}

/// Build Darwin's C/POSIX `_DefaultRuneLocale` structure for 64-bit little-endian guests.
pub fn default_rune_locale() -> Vec<u8> {
    let mut bytes = vec![0_u8; RUNE_LOCALE_SIZE];
    bytes[0..8].copy_from_slice(b"RuneMagA");
    bytes[8..12].copy_from_slice(b"NONE");
    bytes[56..60].copy_from_slice(&(-3_i32).to_le_bytes());

    for ch in 0..256_u32 {
        let flags = match ch {
            0x00..=0x08 | 0x0e..=0x1f | 0x7f => CTYPE_C,
            0x09 => CTYPE_C | CTYPE_S | CTYPE_B,
            0x0a..=0x0d => CTYPE_C | CTYPE_S,
            0x20 => CTYPE_R | CTYPE_B | CTYPE_S,
            0x21..=0x2f | 0x3a..=0x40 | 0x5b..=0x60 | 0x7b..=0x7e => CTYPE_R | CTYPE_P | CTYPE_G,
            0x30..=0x39 => CTYPE_R | CTYPE_X | CTYPE_G | CTYPE_D | (ch - 0x30),
            0x41..=0x46 => CTYPE_R | CTYPE_X | CTYPE_U | CTYPE_G | CTYPE_A | (ch - 0x41 + 10),
            0x47..=0x5a => CTYPE_R | CTYPE_U | CTYPE_G | CTYPE_A,
            0x61..=0x66 => CTYPE_R | CTYPE_X | CTYPE_L | CTYPE_G | CTYPE_A | (ch - 0x61 + 10),
            0x67..=0x7a => CTYPE_R | CTYPE_L | CTYPE_G | CTYPE_A,
            _ => 0,
        };
        let lower = if (0x41..=0x5a).contains(&ch) {
            ch + 32
        } else {
            ch
        };
        let upper = if (0x61..=0x7a).contains(&ch) {
            ch - 32
        } else {
            ch
        };
        let index = ch as usize * 4;
        bytes[60 + index..64 + index].copy_from_slice(&flags.to_le_bytes());
        bytes[1084 + index..1088 + index].copy_from_slice(&lower.to_le_bytes());
        bytes[2108 + index..2112 + index].copy_from_slice(&upper.to_le_bytes());
    }
    bytes
}

/// Bundle-confined read-only POSIX virtual file table for Darwin guests.
pub struct GuestFile {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    pub pos: usize,
    pub is_dir: bool,
}

pub enum GuestFdKind {
    PipeRead(usize),
    PipeWrite(usize),
    Kqueue(BTreeMap<i32, KqueueReadWatch>),
}

pub struct KqueueReadWatch {
    enabled: bool,
    user_data: u64,
}

pub const KEVENT_BYTES: usize = 32;

#[derive(Default)]
pub struct GuestVfs {
    next_fd: i32,
    pub files: BTreeMap<i32, GuestFile>,
    pub extra_fds: BTreeMap<i32, GuestFdKind>,
    pub pipes: Vec<VecDeque<u8>>,
}

impl GuestVfs {
    pub fn new() -> Self {
        Self {
            next_fd: 3,
            files: BTreeMap::new(),
            extra_fds: BTreeMap::new(),
            pipes: Vec::new(),
        }
    }

    pub fn alloc_pipe(&mut self) -> (i32, i32) {
        let pipe_id = self.pipes.len();
        self.pipes.push(VecDeque::new());
        let r = self.next_fd;
        let w = self.next_fd + 1;
        self.next_fd += 2;
        self.extra_fds.insert(r, GuestFdKind::PipeRead(pipe_id));
        self.extra_fds.insert(w, GuestFdKind::PipeWrite(pipe_id));
        (r, w)
    }

    pub fn alloc_kqueue(&mut self) -> i32 {
        let fd = self.next_fd;
        self.next_fd += 1;
        self.extra_fds
            .insert(fd, GuestFdKind::Kqueue(BTreeMap::new()));
        fd
    }

    pub fn close_fd(&mut self, fd: i32) {
        self.files.remove(&fd);
        self.extra_fds.remove(&fd);
        for entry in self.extra_fds.values_mut() {
            if let GuestFdKind::Kqueue(watches) = entry {
                watches.remove(&fd);
            }
        }
    }

    pub fn update_kqueue(&mut self, queue: i32, change: &[u8; KEVENT_BYTES]) -> Result<(), i32> {
        let ident = u64::from_le_bytes(change[..8].try_into().unwrap());
        let fd = i32::try_from(ident).map_err(|_| 9)?;
        let filter = i16::from_le_bytes(change[8..10].try_into().unwrap());
        let flags = u16::from_le_bytes(change[10..12].try_into().unwrap());
        if filter != -1 || flags & !0x000f != 0 {
            return Err(22); // EINVAL
        }
        if !matches!(self.extra_fds.get(&fd), Some(GuestFdKind::PipeRead(_))) {
            return Err(9); // EBADF
        }
        let Some(GuestFdKind::Kqueue(watches)) = self.extra_fds.get_mut(&queue) else {
            return Err(9);
        };
        if flags & 2 != 0 {
            watches.remove(&fd).ok_or(2)?;
            return Ok(());
        }
        if flags & 1 != 0 {
            let user_data = u64::from_le_bytes(change[24..32].try_into().unwrap());
            watches.insert(
                fd,
                KqueueReadWatch {
                    enabled: true,
                    user_data,
                },
            );
        }
        let watch = watches.get_mut(&fd).ok_or(2)?;
        if flags & 0x000c != 0 {
            watch.enabled = flags & 8 == 0;
        }
        Ok(())
    }

    pub fn kqueue_read_events(
        &self,
        queue: i32,
    ) -> Result<impl Iterator<Item = [u8; KEVENT_BYTES]>, i32> {
        let Some(GuestFdKind::Kqueue(watches)) = self.extra_fds.get(&queue) else {
            return Err(9);
        };
        Ok(watches.iter().filter_map(|(&fd, watch)| {
            if !watch.enabled {
                return None;
            }
            let Some(GuestFdKind::PipeRead(pipe)) = self.extra_fds.get(&fd) else {
                return None;
            };
            let bytes = self.pipes[*pipe].len();
            let closed = !self
                .extra_fds
                .values()
                .any(|entry| matches!(entry, GuestFdKind::PipeWrite(other) if other == pipe));
            if bytes == 0 && !closed {
                return None;
            }
            let mut event = [0; KEVENT_BYTES];
            event[..8].copy_from_slice(&(fd as u64).to_le_bytes());
            event[8..10].copy_from_slice(&(-1_i16).to_le_bytes());
            if closed {
                event[10..12].copy_from_slice(&0x8000_u16.to_le_bytes());
            } // EV_EOF
            event[16..24].copy_from_slice(&(bytes as u64).to_le_bytes());
            event[24..32].copy_from_slice(&watch.user_data.to_le_bytes());
            Some(event)
        }))
    }

    pub fn open_at(
        &mut self,
        dir_fd: i32,
        requested: &str,
        bundle_root: Option<&Path>,
    ) -> Result<i32, i32> {
        let Some(root) = bundle_root else {
            return Err(2); // ENOENT
        };
        let base = if dir_fd == -2 {
            // AT_FDCWD
            root.to_path_buf()
        } else if let Some(dir) = self.files.get(&dir_fd) {
            if !dir.is_dir {
                return Err(20); // ENOTDIR
            }
            dir.path.clone()
        } else {
            return Err(9); // EBADF
        };
        let candidate = if Path::new(requested).is_absolute() {
            PathBuf::from(requested)
        } else {
            base.join(requested)
        };
        let Ok(canon) = fs::canonicalize(&candidate) else {
            return Err(2); // ENOENT
        };
        if !canon.starts_with(root) {
            return Err(2); // ENOENT (never expose files outside bundle)
        }
        let metadata = fs::metadata(&canon).map_err(|_| 2_i32)?;
        let is_dir = metadata.is_dir();
        let bytes = if is_dir {
            Vec::new()
        } else {
            if !metadata.is_file() {
                return Err(13); // EACCES
            }
            let used = self
                .files
                .values()
                .map(|file| file.bytes.len())
                .sum::<usize>();
            let available = MAX_OPEN_FILE_BYTES.saturating_sub(used);
            if metadata.len() > available as u64 {
                return Err(27); // EFBIG
            }
            let mut bytes = Vec::new();
            fs::File::open(&canon)
                .map_err(|_| 5_i32)?
                .take(available as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| 5_i32)?;
            if bytes.len() > available {
                return Err(27);
            }
            bytes
        };
        let fd = self.next_fd;
        self.next_fd += 1;
        self.files.insert(
            fd,
            GuestFile {
                path: canon,
                bytes,
                pos: 0,
                is_dir,
            },
        );
        Ok(fd)
    }

    pub fn fill_darwin_stat(file: &GuestFile, out: &mut [u8]) {
        out.fill(0);
        let mode: u16 = if file.is_dir { 0o040755 } else { 0o100644 };
        out[4..6].copy_from_slice(&mode.to_le_bytes());
        out[6..8].copy_from_slice(&1_u16.to_le_bytes());
        let size = file.bytes.len() as i64;
        out[96..104].copy_from_slice(&size.to_le_bytes());
        let blocks = (size + 511) / 512;
        out[104..112].copy_from_slice(&blocks.to_le_bytes());
        out[112..116].copy_from_slice(&4096_i32.to_le_bytes());
    }
}

/// Bounded guest heap backed by a single contiguous byte buffer.
pub struct GuestHeap {
    base: u64,
    limit: usize,
    bytes: Vec<u8>,
    live: BTreeMap<u64, usize>,
}

impl GuestHeap {
    pub fn new(base: u64, limit: usize) -> Self {
        Self {
            base,
            limit,
            bytes: Vec::new(),
            live: BTreeMap::new(),
        }
    }

    pub fn base(&self) -> u64 {
        self.base
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }

    pub fn alloc(&mut self, size: usize, align: usize, zero: bool) -> Result<u64, String> {
        let align = align.max(16);
        if !align.is_power_of_two() || align > 4096 {
            return Err(format!("Unsupported guest heap alignment {align}."));
        }
        let alloc_size = size.max(1);
        let offset = self
            .bytes
            .len()
            .checked_next_multiple_of(align)
            .ok_or("Guest heap alignment overflow.")?;
        let end = offset
            .checked_add(alloc_size)
            .filter(|&end| end <= self.limit)
            .ok_or("Guest heap budget exceeded.")?;
        self.bytes.resize(end, 0);
        if !zero {
            // Keep deterministic zeroed guest memory rather than exposing host memory.
            self.bytes[offset..end].fill(0);
        }
        let address = self.base + offset as u64;
        self.live.insert(address, alloc_size);
        Ok(address)
    }

    pub fn realloc(&mut self, address: u64, new_size: usize) -> Result<u64, String> {
        if address == 0 {
            return self.alloc(new_size, 16, false);
        }
        let old_size = self
            .live
            .remove(&address)
            .ok_or_else(|| format!("Guest realloc of unknown heap pointer {address:#x}."))?;
        if new_size == 0 {
            return Ok(0);
        }
        let old_offset = (address - self.base) as usize;
        let copy_len = old_size.min(new_size);
        let old_data = self.bytes[old_offset..old_offset + copy_len].to_vec();
        let fresh = self.alloc(new_size, 16, false)?;
        let fresh_offset = (fresh - self.base) as usize;
        self.bytes[fresh_offset..fresh_offset + copy_len].copy_from_slice(&old_data);
        Ok(fresh)
    }

    pub fn free(&mut self, address: u64) -> Result<(), String> {
        if address == 0 {
            return Ok(());
        }
        self.live
            .remove(&address)
            .ok_or_else(|| format!("Guest free of unknown heap pointer {address:#x}."))?;
        Ok(())
    }

    pub fn size(&self, address: u64) -> usize {
        self.live.get(&address).copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_pipe_bytes_and_eof_as_kqueue_read_events() {
        let mut vfs = GuestVfs::new();
        let (read, write) = vfs.alloc_pipe();
        let queue = vfs.alloc_kqueue();
        let mut change = [0; KEVENT_BYTES];
        change[..8].copy_from_slice(&(read as u64).to_le_bytes());
        change[8..10].copy_from_slice(&(-1_i16).to_le_bytes());
        change[10..12].copy_from_slice(&1_u16.to_le_bytes());
        change[24..32].copy_from_slice(&42_u64.to_le_bytes());
        vfs.update_kqueue(queue, &change).unwrap();
        assert!(vfs.kqueue_read_events(queue).unwrap().next().is_none());

        vfs.pipes[0].extend(b"abc");
        let event = vfs.kqueue_read_events(queue).unwrap().next().unwrap();
        assert_eq!(u64::from_le_bytes(event[16..24].try_into().unwrap()), 3);
        assert_eq!(u64::from_le_bytes(event[24..32].try_into().unwrap()), 42);

        vfs.pipes[0].clear();
        vfs.close_fd(write);
        let event = vfs.kqueue_read_events(queue).unwrap().next().unwrap();
        assert_eq!(
            u16::from_le_bytes(event[10..12].try_into().unwrap()),
            0x8000
        );
    }

    #[test]
    fn builds_darwin_c_rune_locale_table() {
        let table = default_rune_locale();
        assert_eq!(table.len(), RUNE_LOCALE_SIZE);
        assert_eq!(&table[0..8], b"RuneMagA");
        let runetype = |ch: usize| -> u32 {
            let offset = 60 + ch * 4;
            u32::from_le_bytes(table[offset..offset + 4].try_into().unwrap())
        };
        assert_eq!(runetype(0x09), 0x0002_4200);
        assert_eq!(runetype(0x20), 0x0006_4000);
        assert_eq!(runetype(b'/' as usize), 0x0004_2800);
        assert_eq!(runetype(b'0' as usize), 0x0005_0c00);
        assert_eq!(runetype(b'A' as usize), 0x0005_890a);
        assert_eq!(runetype(b'a' as usize), 0x0005_190a);
    }

    #[test]
    fn guest_heap_allocates_resizes_and_frees() {
        let mut heap = GuestHeap::new(0x1000, 1024);
        let p = heap.alloc(24, 16, true).unwrap();
        assert_eq!(p, 0x1000);
        assert_eq!(heap.size(p), 24);
        heap.bytes_mut()[0..4].copy_from_slice(b"test");
        let p2 = heap.realloc(p, 64).unwrap();
        assert!(p2 >= 0x1010);
        assert_eq!(heap.size(p), 0);
        assert_eq!(heap.size(p2), 64);
        let off = (p2 - 0x1000) as usize;
        assert_eq!(&heap.bytes()[off..off + 4], b"test");
        heap.free(p2).unwrap();
        assert!(heap.free(p2).is_err());
        heap.free(0).unwrap();
    }
}
