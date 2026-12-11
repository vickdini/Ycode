//! Portable Darwin runtime tables and bounded guest heap allocation.

#[cfg(test)]
use crate::simulator_container::STAT_BYTES;
use crate::simulator_container::{
    CONTAINER_ROOT, Container, DIRENT_BYTES, DT_DIR, DT_REG, EACCES, EBADF, EEXIST, EFBIG, EINVAL,
    EISDIR, ENOENT, ENOTDIR, EPERM, O_ACCMODE, O_APPEND, O_CREAT, O_DIRECTORY, O_EXCL, O_RDONLY,
    O_RDWR, O_TRUNC, O_WRONLY, StatInfo, is_container_ancestor, is_container_path,
    normalize_guest_path, write_dirent,
};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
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
    NsOperationQueue = 37,
    UiGestureRecognizer = 38,
    UiDevice = 39,
    NsDateFormatter = 40,
    UiTraitCollection = 41,
    UiWindowScene = 42,
    UiTouch = 43,
    UiEvent = 44,
    CaMetalLayer = 45,
    NsNetService = 46,
    UiPasteboard = 47,
    NsTimer = 48,
    NsMutableString = 49,
    /// Swift's box for value types passed to Objective-C as objects.
    SwiftValue = 50,
    SfSafariViewController = 51,
    NsUserDefaults = 52,
    /// Container controllers the app never gets from the simulator, which code like
    /// `url_launcher`'s top view controller search casts to.
    UiNavigationController = 53,
    UiTabBarController = 54,
    UiStatusBarManager = 55,
    /// Universal links arrive as browsing-web user activities.
    NsUserActivity = 64,
    NsTimeZone = 65,
    // Privacy permissions and notifications (simulator_services.rs).
    UnUserNotificationCenter = 66,
    UnNotificationSettings = 67,
    UnNotificationContent = 68,
    UnNotificationSound = 69,
    UnTimeIntervalNotificationTrigger = 70,
    UnNotificationRequest = 71,
    UnNotification = 72,
    UnNotificationResponse = 73,
    AvCaptureDevice = 74,
    AvAudioSession = 75,
    PhPhotoLibrary = 76,
    ClLocationManager = 77,
    CnContactStore = 78,
    EkEventStore = 79,
    NsError = 80,
    // Simulated location (simulator_location.rs, simulator_services.rs).
    NsDate = 81,
    ClLocation = 82,
    // URL loading (simulator_urlsession.rs).
    NsUrlSession = 83,
    NsUrlSessionConfiguration = 84,
    NsUrlRequest = 85,
    NsUrlSessionTask = 86,
    NsUrlResponse = 87,
    // Lifecycle notifications (simulator_lifecycle.rs).
    NsNotification = 88,
    // Photo pickers, images, alerts, and operations (simulator_photos.rs).
    PhPickerConfiguration = 89,
    PhPickerFilter = 90,
    PhPickerViewController = 91,
    PhPickerResult = 92,
    NsItemProvider = 93,
    UtType = 94,
    UiImage = 95,
    UiImagePickerController = 96,
    UiAlertController = 97,
    UiAlertAction = 98,
    NsOperation = 99,
    NsBlockOperation = 100,
    UiGraphicsImageRenderer = 101,
    UiGraphicsImageRendererFormat = 102,
    UiGraphicsImageRendererContext = 103,
    // Hardware keyboard (simulator_keyboard.rs).
    UiKey = 104,
    UiPress = 105,
    UiPressesEvent = 106,
    // Metal (simulator_metal.rs). `MtlObject` stands for the classes behind
    // protocol objects such as `id<MTLDevice>`.
    MtlCaptureManager = 107,
    MtlCommandBufferDescriptor = 108,
    MtlComputePipelineDescriptor = 109,
    MtlDepthStencilDescriptor = 110,
    MtlFunctionConstantValues = 111,
    MtlRenderPassDescriptor = 112,
    MtlRenderPipelineColorAttachmentDescriptor = 113,
    MtlRenderPipelineDescriptor = 114,
    MtlSamplerDescriptor = 115,
    MtlStencilDescriptor = 116,
    MtlTextureDescriptor = 117,
    MtlVertexDescriptor = 118,
    MpsImageBilinearScale = 119,
    MtlObject = 120,
    NsLock = 121,
    NsUuid = 122,
    NsMapTable = 123,
    WkWebView = 124,
    WkWebViewConfiguration = 125,
    WkUserContentController = 126,
    WkPreferences = 127,
    WkWebpagePreferences = 128,
    WkWebsiteDataStore = 129,
    WkUserScript = 130,
    WkScriptMessage = 131,
    WkNavigationAction = 132,
    WkFrameInfo = 133,
    WkNavigation = 134,
    WkSecurityOrigin = 135,
    WkHttpCookieStore = 136,
    WkNavigationResponse = 137,
    NsEnumerator = 138,
    NsHttpCookie = 139,
    NsUrlAuthenticationChallenge = 140,
    NsUrlCredential = 141,
    NsUrlProtectionSpace = 142,
    WkWebsiteDataRecord = 143,
    // More Foundation classes (simulator_foundation_more.rs).
    NsRegularExpression = 144,
    NsCharacterSet = 145,
    NsScanner = 146,
    NsCalendar = 147,
    NsException = 148,
    NsNotificationQueue = 149,
}

impl SyntheticClass {
    pub fn from_symbol(symbol: &str) -> Option<Self> {
        match symbol {
            // Swift's root class for Swift classes that do not inherit from NSObject.
            "_OBJC_CLASS_$_NSObject" | "_OBJC_CLASS_$__TtCs12_SwiftObject" => Some(Self::NsObject),
            "_OBJC_CLASS_$_UIResponder" => Some(Self::UiResponder),
            "_OBJC_CLASS_$_NSString" => Some(Self::NsString),
            "_OBJC_CLASS_$_NSMutableString" => Some(Self::NsMutableString),
            "_OBJC_CLASS_$_NSFileManager" => Some(Self::NsFileManager),
            "_OBJC_CLASS_$_NSURL" => Some(Self::NsUrl),
            // Clang emits constant `@(n)`, `@[…]`, and `@{…}` literals as statically
            // initialized instances of these classes (see `register_constant_literals`).
            "_OBJC_CLASS_$_NSNumber"
            | "_OBJC_CLASS_$_NSConstantIntegerNumber"
            | "_OBJC_CLASS_$_NSConstantFloatNumber"
            | "_OBJC_CLASS_$_NSConstantDoubleNumber" => Some(Self::NsNumber),
            "_OBJC_CLASS_$_NSBundle" => Some(Self::NsBundle),
            "_OBJC_CLASS_$_NSDictionary" | "_OBJC_CLASS_$_NSConstantDictionary" => {
                Some(Self::NsDictionary)
            }
            "_OBJC_CLASS_$_NSNotificationCenter" => Some(Self::NsNotificationCenter),
            "_OBJC_CLASS_$_NSNotificationQueue" => Some(Self::NsNotificationQueue),
            "_OBJC_CLASS_$_NSPointerArray" => Some(Self::NsPointerArray),
            "_OBJC_CLASS_$_UIApplication" => Some(Self::UiApplication),
            "_OBJC_CLASS_$_NSArray" | "_OBJC_CLASS_$_NSConstantArray" => Some(Self::NsArray),
            "_OBJC_CLASS_$_UIViewController" => Some(Self::UiViewController),
            "_OBJC_CLASS_$_UIView" => Some(Self::UiView),
            "_OBJC_CLASS_$_UIWindow" => Some(Self::UiWindow),
            "_OBJC_CLASS_$_NSProcessInfo" => Some(Self::NsProcessInfo),
            "_OBJC_CLASS_$_UIScreen" => Some(Self::UiScreen),
            "_OBJC_CLASS_$_NSMutableDictionary" => Some(Self::NsMutableDictionary),
            "_OBJC_CLASS_$_NSMutableArray" => Some(Self::NsMutableArray),
            "_OBJC_CLASS_$_NSAssertionHandler" => Some(Self::NsAssertionHandler),
            "_OBJC_CLASS_$_NSMutableSet" => Some(Self::NsMutableSet),
            "_OBJC_CLASS_$_CALayer" => Some(Self::CaLayer),
            "_OBJC_CLASS_$_CAMetalLayer" => Some(Self::CaMetalLayer),
            "_OBJC_CLASS_$_NSLock" => Some(Self::NsLock),
            "_OBJC_CLASS_$_NSUUID" => Some(Self::NsUuid),
            "_OBJC_CLASS_$_NSMapTable" => Some(Self::NsMapTable),
            "_OBJC_CLASS_$_WKWebView" => Some(Self::WkWebView),
            "_OBJC_CLASS_$_WKWebViewConfiguration" => Some(Self::WkWebViewConfiguration),
            "_OBJC_CLASS_$_WKUserContentController" => Some(Self::WkUserContentController),
            "_OBJC_CLASS_$_WKPreferences" => Some(Self::WkPreferences),
            "_OBJC_CLASS_$_WKWebpagePreferences" => Some(Self::WkWebpagePreferences),
            "_OBJC_CLASS_$_WKWebsiteDataStore" => Some(Self::WkWebsiteDataStore),
            "_OBJC_CLASS_$_WKUserScript" => Some(Self::WkUserScript),
            "_OBJC_CLASS_$_WKScriptMessage" => Some(Self::WkScriptMessage),
            "_OBJC_CLASS_$_WKNavigationAction" => Some(Self::WkNavigationAction),
            "_OBJC_CLASS_$_WKFrameInfo" => Some(Self::WkFrameInfo),
            "_OBJC_CLASS_$_WKNavigation" => Some(Self::WkNavigation),
            "_OBJC_CLASS_$_WKSecurityOrigin" => Some(Self::WkSecurityOrigin),
            "_OBJC_CLASS_$_WKHTTPCookieStore" => Some(Self::WkHttpCookieStore),
            "_OBJC_CLASS_$_WKNavigationResponse" => Some(Self::WkNavigationResponse),
            "_OBJC_CLASS_$_NSEnumerator" => Some(Self::NsEnumerator),
            "_OBJC_CLASS_$_NSHTTPCookie" => Some(Self::NsHttpCookie),
            "_OBJC_CLASS_$_NSURLAuthenticationChallenge" => Some(Self::NsUrlAuthenticationChallenge),
            "_OBJC_CLASS_$_NSURLCredential" => Some(Self::NsUrlCredential),
            "_OBJC_CLASS_$_NSURLProtectionSpace" => Some(Self::NsUrlProtectionSpace),
            "_OBJC_CLASS_$_WKWebsiteDataRecord" => Some(Self::WkWebsiteDataRecord),
            "_OBJC_CLASS_$_NSRegularExpression" => Some(Self::NsRegularExpression),
            "_OBJC_CLASS_$_NSCharacterSet" | "_OBJC_CLASS_$_NSMutableCharacterSet" => {
                Some(Self::NsCharacterSet)
            }
            "_OBJC_CLASS_$_NSScanner" => Some(Self::NsScanner),
            "_OBJC_CLASS_$_NSCalendar" => Some(Self::NsCalendar),
            "_OBJC_CLASS_$_NSException" => Some(Self::NsException),
            // An NSCache is a dictionary that never evicts.
            "_OBJC_CLASS_$_NSCache" => Some(Self::NsMutableDictionary),
            "_OBJC_CLASS_$_MTLCaptureManager" => Some(Self::MtlCaptureManager),
            "_OBJC_CLASS_$_MTLCommandBufferDescriptor" => Some(Self::MtlCommandBufferDescriptor),
            "_OBJC_CLASS_$_MTLComputePipelineDescriptor" => Some(Self::MtlComputePipelineDescriptor),
            "_OBJC_CLASS_$_MTLDepthStencilDescriptor" => Some(Self::MtlDepthStencilDescriptor),
            "_OBJC_CLASS_$_MTLFunctionConstantValues" => Some(Self::MtlFunctionConstantValues),
            "_OBJC_CLASS_$_MTLRenderPassDescriptor" => Some(Self::MtlRenderPassDescriptor),
            "_OBJC_CLASS_$_MTLRenderPipelineColorAttachmentDescriptor" => Some(Self::MtlRenderPipelineColorAttachmentDescriptor),
            "_OBJC_CLASS_$_MTLRenderPipelineDescriptor" => Some(Self::MtlRenderPipelineDescriptor),
            "_OBJC_CLASS_$_MTLSamplerDescriptor" => Some(Self::MtlSamplerDescriptor),
            "_OBJC_CLASS_$_MTLStencilDescriptor" => Some(Self::MtlStencilDescriptor),
            "_OBJC_CLASS_$_MTLTextureDescriptor" => Some(Self::MtlTextureDescriptor),
            "_OBJC_CLASS_$_MTLVertexDescriptor" => Some(Self::MtlVertexDescriptor),
            "_OBJC_CLASS_$_MPSImageBilinearScale" => Some(Self::MpsImageBilinearScale),
            "_OBJC_CLASS_$_NSThread" => Some(Self::NsThread),
            "_OBJC_CLASS_$_CADisplayLink" => Some(Self::CaDisplayLink),
            "_OBJC_CLASS_$_NSRunLoop" => Some(Self::NsRunLoop),
            "_OBJC_CLASS_$_NSLocale" => Some(Self::NsLocale),
            "_OBJC_CLASS_$_NSJSONSerialization" => Some(Self::NsJsonSerialization),
            "_OBJC_CLASS_$_NSData" | "_OBJC_CLASS_$_NSMutableData" => Some(Self::NsData),
            "_OBJC_CLASS_$_NSNull" => Some(Self::NsNull),
            "_OBJC_CLASS_$_UIStoryboard" => Some(Self::UiStoryboard),
            "_OBJC_CLASS_$_UIScrollView" => Some(Self::UiScrollView),
            "_OBJC_CLASS_$_UIColor" => Some(Self::UiColor),
            "_OBJC_CLASS_$_NSOperationQueue" => Some(Self::NsOperationQueue),
            "_OBJC_CLASS_$_UIGestureRecognizer"
            | "_OBJC_CLASS_$_UIHoverGestureRecognizer"
            | "_OBJC_CLASS_$_UIPanGestureRecognizer"
            | "_OBJC_CLASS_$_UIPinchGestureRecognizer"
            | "_OBJC_CLASS_$_UIRotationGestureRecognizer" => Some(Self::UiGestureRecognizer),
            "_OBJC_CLASS_$_UIDevice" => Some(Self::UiDevice),
            "_OBJC_CLASS_$_NSDateFormatter" => Some(Self::NsDateFormatter),
            "_OBJC_CLASS_$_UITraitCollection" => Some(Self::UiTraitCollection),
            "_OBJC_CLASS_$_UIWindowScene" => Some(Self::UiWindowScene),
            "_OBJC_CLASS_$_UITouch" => Some(Self::UiTouch),
            "_OBJC_CLASS_$_UIEvent" => Some(Self::UiEvent),
            "_OBJC_CLASS_$_NSNetService" => Some(Self::NsNetService),
            "_OBJC_CLASS_$_UIPasteboard" => Some(Self::UiPasteboard),
            "_OBJC_CLASS_$_SFSafariViewController" => Some(Self::SfSafariViewController),
            "_OBJC_CLASS_$_NSTimer" => Some(Self::NsTimer),
            "_OBJC_CLASS_$_NSUserDefaults" => Some(Self::NsUserDefaults),
            "_OBJC_CLASS_$_UINavigationController" => Some(Self::UiNavigationController),
            "_OBJC_CLASS_$_UITabBarController" => Some(Self::UiTabBarController),
            "_OBJC_CLASS_$_UIStatusBarManager" => Some(Self::UiStatusBarManager),
            "_OBJC_CLASS_$_UNUserNotificationCenter" => Some(Self::UnUserNotificationCenter),
            "_OBJC_CLASS_$_UNNotificationSettings" => Some(Self::UnNotificationSettings),
            "_OBJC_CLASS_$_UNNotificationContent" => Some(Self::UnNotificationContent),
            "_OBJC_CLASS_$_UNNotificationSound" => Some(Self::UnNotificationSound),
            "_OBJC_CLASS_$_UNTimeIntervalNotificationTrigger" => Some(Self::UnTimeIntervalNotificationTrigger),
            "_OBJC_CLASS_$_UNNotificationRequest" => Some(Self::UnNotificationRequest),
            "_OBJC_CLASS_$_UNNotification" => Some(Self::UnNotification),
            "_OBJC_CLASS_$_UNNotificationResponse" => Some(Self::UnNotificationResponse),
            "_OBJC_CLASS_$_AVCaptureDevice" => Some(Self::AvCaptureDevice),
            "_OBJC_CLASS_$_AVAudioSession" => Some(Self::AvAudioSession),
            "_OBJC_CLASS_$_PHPhotoLibrary" => Some(Self::PhPhotoLibrary),
            "_OBJC_CLASS_$_CLLocationManager" => Some(Self::ClLocationManager),
            "_OBJC_CLASS_$_CNContactStore" => Some(Self::CnContactStore),
            "_OBJC_CLASS_$_EKEventStore" => Some(Self::EkEventStore),
            "_OBJC_CLASS_$_NSError" => Some(Self::NsError),
            "_OBJC_CLASS_$_NSDate" => Some(Self::NsDate),
            "_OBJC_CLASS_$_CLLocation" => Some(Self::ClLocation),
            "_OBJC_CLASS_$_NSURLSession" => Some(Self::NsUrlSession),
            "_OBJC_CLASS_$_NSURLSessionConfiguration" => Some(Self::NsUrlSessionConfiguration),
            "_OBJC_CLASS_$_NSURLRequest" | "_OBJC_CLASS_$_NSMutableURLRequest" => {
                Some(Self::NsUrlRequest)
            }
            "_OBJC_CLASS_$_NSURLSessionTask" | "_OBJC_CLASS_$_NSURLSessionDataTask" => {
                Some(Self::NsUrlSessionTask)
            }
            "_OBJC_CLASS_$_NSURLResponse" | "_OBJC_CLASS_$_NSHTTPURLResponse" => {
                Some(Self::NsUrlResponse)
            }
            "_OBJC_CLASS_$_NSNotification" => Some(Self::NsNotification),
            "_OBJC_CLASS_$_PHPickerConfiguration" => Some(Self::PhPickerConfiguration),
            "_OBJC_CLASS_$_PHPickerFilter" => Some(Self::PhPickerFilter),
            "_OBJC_CLASS_$_PHPickerViewController" => Some(Self::PhPickerViewController),
            "_OBJC_CLASS_$_PHPickerResult" => Some(Self::PhPickerResult),
            "_OBJC_CLASS_$_NSItemProvider" => Some(Self::NsItemProvider),
            "_OBJC_CLASS_$_UTType" => Some(Self::UtType),
            "_OBJC_CLASS_$_UIImage" => Some(Self::UiImage),
            "_OBJC_CLASS_$_UIImagePickerController" => Some(Self::UiImagePickerController),
            "_OBJC_CLASS_$_UIAlertController" => Some(Self::UiAlertController),
            "_OBJC_CLASS_$_UIAlertAction" => Some(Self::UiAlertAction),
            "_OBJC_CLASS_$_NSOperation" => Some(Self::NsOperation),
            "_OBJC_CLASS_$_NSBlockOperation" => Some(Self::NsBlockOperation),
            "_OBJC_CLASS_$_UIGraphicsImageRenderer" => Some(Self::UiGraphicsImageRenderer),
            "_OBJC_CLASS_$_UIGraphicsImageRendererFormat" => Some(Self::UiGraphicsImageRendererFormat),
            "_OBJC_CLASS_$_UIGraphicsImageRendererContext" => Some(Self::UiGraphicsImageRendererContext),
            "_OBJC_CLASS_$_UNMutableNotificationContent" => Some(Self::UnNotificationContent),
            "_OBJC_CLASS_$_NSUserActivity" => Some(Self::NsUserActivity),
            "_OBJC_CLASS_$_NSTimeZone" => Some(Self::NsTimeZone),
            "_OBJC_CLASS_$_UIFont" => Some(Self::CtFont),
            "_OBJC_CLASS_$_NSSet" => Some(Self::NsMutableSet),
            "_OBJC_CLASS_$_NSAttributedString" | "_OBJC_CLASS_$_NSMutableAttributedString" => {
                Some(Self::NsString)
            }
            "_OBJC_CLASS_$_CAShapeLayer" => Some(Self::CaLayer),
            "_OBJC_CLASS_$_NSValue" => Some(Self::NsNumber),
            "_OBJC_CLASS_$_UILabel"
            | "_OBJC_CLASS_$_UITextField"
            | "_OBJC_CLASS_$_UISwitch"
            | "_OBJC_CLASS_$_UIVisualEffectView" => Some(Self::UiView),
            "_OBJC_CLASS_$_UIActivityViewController"
            | "_OBJC_CLASS_$_UIInputViewController"
            | "_OBJC_CLASS_$_UIReferenceLibraryViewController" => Some(Self::UiViewController),
            "_OBJC_CLASS_$_UIAccessibilityElement"
            | "_OBJC_CLASS_$_UIAccessibilityCustomAction"
            | "_OBJC_CLASS_$_CATransaction"
            | "_OBJC_CLASS_$_CASpringAnimation"
            | "_OBJC_CLASS_$_NSPredicate"
            // Swift's `DispatchQueue`, `DispatchGroup`, and `DispatchSource`; the
            // overlay's entry points create the objects.
            | "_OBJC_CLASS_$_OS_dispatch_group"
            | "_OBJC_CLASS_$_OS_dispatch_queue"
            | "_OBJC_CLASS_$_OS_dispatch_source"
            | "_OBJC_CLASS_$_UIBlurEffect"
            | "_OBJC_CLASS_$_UICommand"
            | "_OBJC_CLASS_$_UIEditMenuConfiguration"
            | "_OBJC_CLASS_$_UIEditMenuInteraction"
            | "_OBJC_CLASS_$_UIImpactFeedbackGenerator"
            // Photo assets, which the library doesn't model yet.
            | "_OBJC_CLASS_$_PHImageManager"
            | "_OBJC_CLASS_$_PHAsset"
            | "_OBJC_CLASS_$_UIIndirectScribbleInteraction"
            | "_OBJC_CLASS_$_UIMenu"
            | "_OBJC_CLASS_$_UIScribbleInteraction"
            | "_OBJC_CLASS_$_UISelectionFeedbackGenerator"
            | "_OBJC_CLASS_$_UITextChecker"
            | "_OBJC_CLASS_$_UITextInputStringTokenizer"
            | "_OBJC_CLASS_$_UITextInteraction"
            | "_OBJC_CLASS_$_UITextPlaceholder"
            | "_OBJC_CLASS_$_UITextPosition"
            | "_OBJC_CLASS_$_UITextRange"
            | "_OBJC_CLASS_$_UITextSelectionRect"
            | "_OBJC_CLASS_$_UIWindowSceneGeometryPreferencesIOS" => Some(Self::NsObject),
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
            37 => Some(Self::NsOperationQueue),
            38 => Some(Self::UiGestureRecognizer),
            39 => Some(Self::UiDevice),
            40 => Some(Self::NsDateFormatter),
            41 => Some(Self::UiTraitCollection),
            42 => Some(Self::UiWindowScene),
            43 => Some(Self::UiTouch),
            44 => Some(Self::UiEvent),
            45 => Some(Self::CaMetalLayer),
            46 => Some(Self::NsNetService),
            47 => Some(Self::UiPasteboard),
            48 => Some(Self::NsTimer),
            49 => Some(Self::NsMutableString),
            50 => Some(Self::SwiftValue),
            51 => Some(Self::SfSafariViewController),
            52 => Some(Self::NsUserDefaults),
            53 => Some(Self::UiNavigationController),
            54 => Some(Self::UiTabBarController),
            55 => Some(Self::UiStatusBarManager),
            64 => Some(Self::NsUserActivity),
            65 => Some(Self::NsTimeZone),
            66 => Some(Self::UnUserNotificationCenter),
            67 => Some(Self::UnNotificationSettings),
            68 => Some(Self::UnNotificationContent),
            69 => Some(Self::UnNotificationSound),
            70 => Some(Self::UnTimeIntervalNotificationTrigger),
            71 => Some(Self::UnNotificationRequest),
            72 => Some(Self::UnNotification),
            73 => Some(Self::UnNotificationResponse),
            74 => Some(Self::AvCaptureDevice),
            75 => Some(Self::AvAudioSession),
            76 => Some(Self::PhPhotoLibrary),
            77 => Some(Self::ClLocationManager),
            78 => Some(Self::CnContactStore),
            79 => Some(Self::EkEventStore),
            80 => Some(Self::NsError),
            81 => Some(Self::NsDate),
            82 => Some(Self::ClLocation),
            83 => Some(Self::NsUrlSession),
            84 => Some(Self::NsUrlSessionConfiguration),
            85 => Some(Self::NsUrlRequest),
            86 => Some(Self::NsUrlSessionTask),
            87 => Some(Self::NsUrlResponse),
            88 => Some(Self::NsNotification),
            89 => Some(Self::PhPickerConfiguration),
            90 => Some(Self::PhPickerFilter),
            91 => Some(Self::PhPickerViewController),
            92 => Some(Self::PhPickerResult),
            93 => Some(Self::NsItemProvider),
            94 => Some(Self::UtType),
            95 => Some(Self::UiImage),
            96 => Some(Self::UiImagePickerController),
            97 => Some(Self::UiAlertController),
            98 => Some(Self::UiAlertAction),
            99 => Some(Self::NsOperation),
            100 => Some(Self::NsBlockOperation),
            101 => Some(Self::UiGraphicsImageRenderer),
            102 => Some(Self::UiGraphicsImageRendererFormat),
            103 => Some(Self::UiGraphicsImageRendererContext),
            104 => Some(Self::UiKey),
            105 => Some(Self::UiPress),
            106 => Some(Self::UiPressesEvent),
            107 => Some(Self::MtlCaptureManager),
            108 => Some(Self::MtlCommandBufferDescriptor),
            109 => Some(Self::MtlComputePipelineDescriptor),
            110 => Some(Self::MtlDepthStencilDescriptor),
            111 => Some(Self::MtlFunctionConstantValues),
            112 => Some(Self::MtlRenderPassDescriptor),
            113 => Some(Self::MtlRenderPipelineColorAttachmentDescriptor),
            114 => Some(Self::MtlRenderPipelineDescriptor),
            115 => Some(Self::MtlSamplerDescriptor),
            116 => Some(Self::MtlStencilDescriptor),
            117 => Some(Self::MtlTextureDescriptor),
            118 => Some(Self::MtlVertexDescriptor),
            119 => Some(Self::MpsImageBilinearScale),
            120 => Some(Self::MtlObject),
            121 => Some(Self::NsLock),
            122 => Some(Self::NsUuid),
            123 => Some(Self::NsMapTable),
            124 => Some(Self::WkWebView),
            125 => Some(Self::WkWebViewConfiguration),
            126 => Some(Self::WkUserContentController),
            127 => Some(Self::WkPreferences),
            128 => Some(Self::WkWebpagePreferences),
            129 => Some(Self::WkWebsiteDataStore),
            130 => Some(Self::WkUserScript),
            131 => Some(Self::WkScriptMessage),
            132 => Some(Self::WkNavigationAction),
            133 => Some(Self::WkFrameInfo),
            134 => Some(Self::WkNavigation),
            135 => Some(Self::WkSecurityOrigin),
            136 => Some(Self::WkHttpCookieStore),
            137 => Some(Self::WkNavigationResponse),
            138 => Some(Self::NsEnumerator),
            139 => Some(Self::NsHttpCookie),
            140 => Some(Self::NsUrlAuthenticationChallenge),
            141 => Some(Self::NsUrlCredential),
            142 => Some(Self::NsUrlProtectionSpace),
            143 => Some(Self::WkWebsiteDataRecord),
            144 => Some(Self::NsRegularExpression),
            145 => Some(Self::NsCharacterSet),
            146 => Some(Self::NsScanner),
            147 => Some(Self::NsCalendar),
            148 => Some(Self::NsException),
            149 => Some(Self::NsNotificationQueue),
            _ => None,
        }
    }

    pub fn superclass(self) -> Option<Self> {
        match self {
            Self::NsObject => None,
            Self::NsMutableString => Some(Self::NsString),
            Self::NsMutableDictionary => Some(Self::NsDictionary),
            Self::NsMutableArray => Some(Self::NsArray),
            Self::UiScrollView | Self::UiWindow | Self::WkWebView => Some(Self::UiView),
            Self::CaMetalLayer => Some(Self::CaLayer),
            Self::SfSafariViewController
            | Self::UiNavigationController
            | Self::UiTabBarController
            | Self::PhPickerViewController
            | Self::UiAlertController => Some(Self::UiViewController),
            Self::UiImagePickerController => Some(Self::UiNavigationController),
            Self::NsBlockOperation => Some(Self::NsOperation),
            Self::UiView | Self::UiViewController | Self::UiApplication | Self::UiWindowScene => {
                Some(Self::UiResponder)
            }
            Self::UiResponder => Some(Self::NsObject),
            Self::UiPressesEvent => Some(Self::UiEvent),
            _ => Some(Self::NsObject),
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
    /// A hardware keyboard key (`UIKey`); the strings are guest NSStrings.
    KeyboardKey { code: u16, modifiers: u64, characters: u64, unmodified: u64 },
    /// A key press (`UIPress`) with its `UIKey`.
    Press {
        phase: u64,
        key: u64,
        timestamp_s: f64,
        event: crate::simulator_keyboard::KeyEvent,
    },
    /// A `UIPressesEvent`.
    PressesEvent { timestamp_s: f64, presses: Vec<u64>, modifiers: u64 },
    /// A `UIPasteboard`, by index into `simulator_pasteboard::Pasteboards`.
    Pasteboard { index: usize },
    FileManager,
    Url {
        path: Vec<u8>,
    },
    NumberBool(bool),
    NumberInt(i64),
    NumberFloat(f64),
    /// An `NSValue` holding a `CGRect` (x, y, width, height); points keep
    /// their coordinates in the first two.
    RectValue([f64; 4]),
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
    /// A `UIColor` (also its `CGColor`): red, green, blue, and alpha.
    Color {
        rgba: [f32; 4],
    },
    ViewController {
        view: u64,
    },
    /// An in-app browser. Ycode reports its URL when it is presented.
    SafariViewController {
        url: Vec<u8>,
        delegate: u64,
    },
    Storyboard {
        root_class: String,
    },
    FontCollection,
    FontDescriptor {
        index: usize,
        /// The font's variation coordinates (`kCTFontVariationAttribute`).
        variations: BTreeMap<u32, f64>,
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
        target_selector: Option<(u64, u64)>,
        deadline: Option<u64>,
        interval: Option<u64>,
        valid: bool,
    },
    Thread {
        tid: usize,
    },
    NotificationCenter,
    /// `NSNotificationQueue`'s default queue; the queued notifications are the
    /// simulator's.
    NotificationQueue,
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
    OperationQueue,
    /// An `NSLock`, which locks the mutex keyed by its own address.
    Lock,
    GestureRecognizer,
    Device,
    TraitCollection,
    Window,
    WindowScene,
    StatusBarManager,
    Touch {
        x: f64,
        y: f64,
        phase: i64,
        timestamp_s: f64,
    },
    Event {
        timestamp_s: f64,
        /// Every touch on the screen, for `allTouches`.
        touches: Vec<u64>,
        /// A shake motion event (`UIEventTypeMotion`,
        /// `UIEventSubtypeMotionShake`) rather than a touch event.
        shake: bool,
    },
    PlainObject,
    /// An `NSMapTable`: its entries in insertion order and its key and
    /// value `NSPointerFunctionsOptions`. Weak entries whose object is gone
    /// read as absent.
    MapTable {
        entries: Vec<(u64, u64)>,
        key_options: u64,
        value_options: u64,
    },
    /// An `NSEnumerator` over a snapshot of objects.
    Enumerator {
        items: Vec<u64>,
        next: usize,
    },
    /// An `NSPredicate` made with `predicateWithBlock:`; the block isn't
    /// copied, so it's evaluated before the caller's frame returns.
    Predicate {
        block: u64,
    },
    /// A Swift value boxed as an object: its type metadata and a heap copy.
    SwiftValue { metadata: u64, storage: u64 },
    /// `NSUserDefaults` for a suite, or for the app's own domain when `None`.
    UserDefaults { suite: Option<Vec<u8>> },
    /// An `NSUserActivity`, such as a universal link.
    UserActivity {
        activity_type: Vec<u8>,
        webpage_url: u64,
    },
    /// A time zone by IANA name, or the device's time zone when `None`.
    TimeZone { name: Option<String> },
    /// An `NSDateFormatter`, which keeps its format; it does not format yet.
    DateFormatter { format: Vec<u8> },
    /// Notifications and privacy-protected services.
    Service(crate::simulator_services::ServiceObject),
}

impl SyntheticObjectKind {
    pub fn class(&self) -> SyntheticClass {
        match self {
            Self::FileManager => SyntheticClass::NsFileManager,
            Self::Url { .. } => SyntheticClass::NsUrl,
            Self::NumberBool(_) | Self::NumberInt(_) | Self::NumberFloat(_) | Self::RectValue(_) => {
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
            Self::Color { .. } => SyntheticClass::UiColor,
            Self::ViewController { .. } => SyntheticClass::UiViewController,
            Self::SafariViewController { .. } => SyntheticClass::SfSafariViewController,
            Self::Storyboard { .. } => SyntheticClass::UiStoryboard,
            Self::DisplayLink { .. } => SyntheticClass::CaDisplayLink,
            Self::RunLoop => SyntheticClass::CfRunLoop,
            Self::RunLoopTimer { target_selector: Some(_), .. } => SyntheticClass::NsTimer,
            Self::RunLoopTimer { .. } => SyntheticClass::CfRunLoopTimer,
            Self::Thread { .. } => SyntheticClass::NsThread,
            Self::NotificationCenter => SyntheticClass::NsNotificationCenter,
            Self::NotificationQueue => SyntheticClass::NsNotificationQueue,
            Self::PointerArray { .. } => SyntheticClass::NsPointerArray,
            Self::Array { .. } => SyntheticClass::NsArray,
            Self::Application => SyntheticClass::UiApplication,
            Self::ProcessInfo => SyntheticClass::NsProcessInfo,
            Self::Locale { .. } => SyntheticClass::NsLocale,
            Self::Screen => SyntheticClass::UiScreen,
            Self::AssertionHandler => SyntheticClass::NsAssertionHandler,
            Self::OperationQueue => SyntheticClass::NsOperationQueue,
            Self::Lock => SyntheticClass::NsLock,
            Self::GestureRecognizer => SyntheticClass::UiGestureRecognizer,
            Self::Device => SyntheticClass::UiDevice,
            Self::TraitCollection => SyntheticClass::UiTraitCollection,
            Self::Window => SyntheticClass::UiWindow,
            Self::WindowScene => SyntheticClass::UiWindowScene,
            Self::StatusBarManager => SyntheticClass::UiStatusBarManager,
            Self::UserActivity { .. } => SyntheticClass::NsUserActivity,
            Self::Touch { .. } => SyntheticClass::UiTouch,
            Self::Event { .. } => SyntheticClass::UiEvent,
            Self::KeyboardKey { .. } => SyntheticClass::UiKey,
            Self::Press { .. } => SyntheticClass::UiPress,
            Self::PressesEvent { .. } => SyntheticClass::UiPressesEvent,
            Self::PlainObject | Self::Predicate { .. } => SyntheticClass::NsObject,
            Self::MapTable { .. } => SyntheticClass::NsMapTable,
            Self::Enumerator { .. } => SyntheticClass::NsEnumerator,
            Self::SwiftValue { .. } => SyntheticClass::SwiftValue,
            Self::UserDefaults { .. } => SyntheticClass::NsUserDefaults,
            Self::TimeZone { .. } => SyntheticClass::NsTimeZone,
            Self::DateFormatter { .. } => SyntheticClass::NsDateFormatter,
            Self::Pasteboard { .. } => SyntheticClass::UiPasteboard,
            Self::Service(object) => object.class(),
        }
    }
}

/// Maps a POSIX guest path (which may use `/`, a virtual bundle prefix, or a
/// native path produced by `NSBundle`) onto a host `PathBuf` for bundle-confined
/// canonicalization on Windows, Linux, and macOS.
pub fn resolve_guest_bundle_path(base: &Path, root: &Path, requested: &str) -> PathBuf {
    if let Some(stripped) = requested.strip_prefix('/') {
        // Map guest POSIX paths rooted at the bundle (e.g. `/C:/.../Runner.app/...`
        // on Windows or `/.../Runner.app/...` on Unix) back onto the host `root`.
        let root_posix = path_to_guest_posix(root);
        let root_trimmed = root_posix.trim_end_matches('/');
        if let Some(rest) = requested.strip_prefix(root_trimmed)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            let rel = rest.trim_start_matches('/');
            let mut path = root.to_path_buf();
            for part in rel.split('/').filter(|p| !p.is_empty()) {
                path.push(part);
            }
            return path;
        }
        if Path::new(requested).is_absolute() {
            return PathBuf::from(requested);
        }
        let mut path = PathBuf::from("/");
        for part in stripped.split('/').filter(|p| !p.is_empty()) {
            path.push(part);
        }
        return path;
    }
    if Path::new(requested).is_absolute() {
        return PathBuf::from(requested);
    }
    let mut path = base.to_path_buf();
    for part in requested.split('/').filter(|p| !p.is_empty()) {
        path.push(part);
    }
    path
}

/// Converts a host filesystem path into a POSIX-style guest path with `/`
/// separators so iOS/Flutter code sees uniform POSIX paths on Windows and Linux.
pub fn path_to_guest_posix(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let trimmed = raw
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!("//{rest}"))
        .or_else(|| raw.strip_prefix(r"\\?\").map(str::to_owned))
        .unwrap_or_else(|| raw.into_owned());
    let posix = trimmed.replace('\\', "/");
    if posix.starts_with('/') {
        posix
    } else {
        format!("/{posix}")
    }
}

/// Joins a POSIX guest path with a child path component using `/` separators on all host OSes.
pub fn join_guest_posix_path(base: &str, component: &str) -> String {
    let comp = component.replace('\\', "/");
    if comp.starts_with('/') {
        return comp;
    }
    let comp = comp.trim_start_matches('/');
    if base.is_empty() {
        return comp.to_owned();
    }
    let base_trimmed = base.trim_end_matches('/');
    if base_trimmed.is_empty() {
        format!("/{comp}")
    } else if comp.is_empty() {
        base_trimmed.to_owned()
    } else {
        format!("{base_trimmed}/{comp}")
    }
}

/// `path` without trailing slashes, keeping a lone `/`.
fn trim_trailing_slashes(path: &str) -> &str {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() && path.starts_with('/') { "/" } else { trimmed }
}

/// `-[NSString lastPathComponent]`.
pub fn last_path_component(path: &str) -> &str {
    let path = trim_trailing_slashes(path);
    if path == "/" {
        return path;
    }
    path.rsplit('/').next().unwrap_or(path)
}

/// `-[NSString stringByDeletingLastPathComponent]`.
pub fn deleting_last_path_component(path: &str) -> &str {
    let path = trim_trailing_slashes(path);
    match path.rfind('/') {
        Some(0) => "/",
        Some(index) => trim_trailing_slashes(&path[..index]),
        None => "",
    }
}

/// `-[NSString pathExtension]`.
pub fn path_extension(path: &str) -> &str {
    let name = last_path_component(path);
    match name.rfind('.') {
        Some(index) if index > 0 => &name[index + 1..],
        _ => "",
    }
}

/// `-[NSString stringByDeletingPathExtension]`.
pub fn deleting_path_extension(path: &str) -> &str {
    let trimmed = trim_trailing_slashes(path);
    let name = last_path_component(trimmed);
    match name.rfind('.') {
        Some(index) if index > 0 && trimmed != "/" => {
            &trimmed[..trimmed.len() - name.len() + index]
        }
        _ => trimmed,
    }
}

/// `-[NSString stringByAppendingPathExtension:]`.
pub fn appending_path_extension(path: &str, extension: &str) -> String {
    format!("{}.{extension}", trim_trailing_slashes(path))
}

/// `-[NSFileManager createDirectoryAtPath:withIntermediateDirectories:...]` in
/// the app container: with intermediates, existing directories are fine.
pub fn create_directories(
    container: &mut crate::simulator_container::Container,
    path: &str,
    intermediates: bool,
) -> bool {
    let path = trim_trailing_slashes(path);
    if !crate::simulator_container::is_container_path(path) {
        return false;
    }
    let is_dir = |container: &crate::simulator_container::Container, path: &str| {
        container.lookup(path).is_ok_and(|ino| container.is_dir(ino))
    };
    if !intermediates {
        return container.mkdir(path, 0o755).is_ok();
    }
    let mut prefix = String::new();
    for part in path.split('/').filter(|part| !part.is_empty()) {
        prefix.push('/');
        prefix.push_str(part);
        if !crate::simulator_container::is_container_path(&prefix) || is_dir(container, &prefix) {
            continue;
        }
        if container.mkdir(&prefix, 0o755).is_err() {
            return false;
        }
    }
    is_dir(container, path)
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

/// An `NSNotificationCenter` observer: an object and its selector
/// (`addObserver:selector:name:object:`), or a copied block with an opaque
/// observer object (`addObserverForName:object:queue:usingBlock:`), for which
/// `selector` is empty and `block` is the block.
pub struct NotificationObserver {
    pub observer: u64,
    pub selector: Vec<u8>,
    pub name: Vec<u8>,
    pub object: u64,
    /// The block, or 0 for a selector observer.
    pub block: u64,
}

/// Whom a posted notification reaches: an object's method, by selector name,
/// or a block, which takes the notification as its argument.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotificationTarget {
    Selector { observer: u64, selector: Vec<u8> },
    Block(u64),
}

impl NotificationObserver {
    /// Whether a notification with this name and object reaches the observer:
    /// an observer registered without a name hears every notification, and
    /// one without an object hears every sender's.
    pub fn receives(&self, name: &[u8], object: u64) -> bool {
        (self.name.is_empty() || self.name == name)
            && (self.object == 0 || self.object == object)
            && (self.block != 0 || !self.selector.is_empty())
    }

    /// Whether this registration is `target`'s and still hears the
    /// notification: one removed during a post hears nothing more of it.
    pub fn delivers(&self, target: &NotificationTarget, name: &[u8], object: u64) -> bool {
        let same = match target {
            NotificationTarget::Block(block) => self.block == *block,
            NotificationTarget::Selector { observer, selector } => {
                self.block == 0 && self.observer == *observer && self.selector == *selector
            }
        };
        same && self.receives(name, object)
    }

    pub fn target(&self) -> NotificationTarget {
        if self.block != 0 {
            NotificationTarget::Block(self.block)
        } else {
            NotificationTarget::Selector { observer: self.observer, selector: self.selector.clone() }
        }
    }
}

/// The observers a notification reaches, in registration order.
pub fn notification_targets(observers: &[NotificationObserver], name: &[u8], object: u64) -> Vec<NotificationTarget> {
    observers.iter().filter(|observer| observer.receives(name, object)).map(NotificationObserver::target).collect()
}

pub const MAX_SYNTHETIC_OBJECTS: u64 = 65_536;

pub struct FoundationState {
    object_base: u64,
    next_id: u64,
    free_addresses: VecDeque<u64>,
    pub objects: BTreeMap<u64, SyntheticObject>,
    pub virtual_files: BTreeSet<Vec<u8>>,
    pub observers: Vec<NotificationObserver>,
    pub file_manager: Option<u64>,
    pub main_bundle: Option<u64>,
    pub notification_center: Option<u64>,
    pub notification_queue: Option<u64>,
    pub shared_application: Option<u64>,
    pub process_info: Option<u64>,
    pub main_screen: Option<u64>,
    pub current_locale: Option<u64>,
    pub local_time_zone: Option<u64>,
    pub null: Option<u64>,
    pub white_color: Option<u64>,
    pub main_operation_queue: Option<u64>,
    pub current_device: Option<u64>,
    pub trait_collection: Option<u64>,
    pub key_window: Option<u64>,
    pub window_scene: Option<u64>,
    pub status_bar_manager: Option<u64>,
    pub standard_user_defaults: Option<u64>,
    /// The canonical selector for each name: the string the first loaded image's
    /// selector references point to, which every image's references now share, as
    /// the Objective-C runtime uniques them.
    pub selectors: HashMap<Vec<u8>, u64>,
    /// Display links stop while the app is in the background.
    pub display_links_suspended: bool,
    /// Every display link created, so the scheduler finds them without
    /// scanning all objects; released ones are skipped by their kind.
    pub display_links: BTreeSet<u64>,
    /// Timers that `performSelector:withObject:afterDelay:` scheduled, which
    /// pass their object rather than themselves.
    pub delayed_performs: BTreeSet<u64>,
    /// Objects kept alive only by the containers holding them: their last
    /// outside reference went while an array, set, or dictionary held them.
    adopted: BTreeSet<u64>,
    /// The app's own objects whose last reference a freed container held:
    /// the simulator releases them, which may run their -dealloc.
    released_guests: Vec<u64>,
}

/// The Foundation objects a container holds.
fn members(kind: &SyntheticObjectKind) -> Vec<u64> {
    match kind {
        SyntheticObjectKind::Array { items } | SyntheticObjectKind::MutableSet { items } => items.clone(),
        SyntheticObjectKind::MutableDictionary { entries } => entries.values().copied().collect(),
        // CFDictionaries retain explicitly, per their callbacks.
        _ => Vec::new(),
    }
}

impl FoundationState {
    pub fn new(object_base: u64) -> Self {
        Self {
            object_base,
            next_id: 1,
            free_addresses: VecDeque::new(),
            objects: BTreeMap::new(),
            display_links: BTreeSet::new(),
            adopted: BTreeSet::new(),
            released_guests: Vec::new(),
            virtual_files: BTreeSet::new(),
            observers: Vec::new(),
            file_manager: None,
            main_bundle: None,
            notification_center: None,
            notification_queue: None,
            shared_application: None,
            process_info: None,
            main_screen: None,
            current_locale: None,
            local_time_zone: None,
            null: None,
            white_color: None,
            main_operation_queue: None,
            current_device: None,
            trait_collection: None,
            key_window: None,
            window_scene: None,
            status_bar_manager: None,
            standard_user_defaults: None,
            selectors: HashMap::new(),
            display_links_suspended: false,
            delayed_performs: BTreeSet::new(),
        }
    }

    pub fn alloc(&mut self, kind: SyntheticObjectKind, immortal: bool) -> Result<u64, String> {
        let address = if self.next_id <= MAX_SYNTHETIC_OBJECTS {
            let address = self.object_base + self.next_id * 16;
            self.next_id += 1;
            address
        } else if let Some(reused) = self.free_addresses.pop_front() {
            reused
        } else {
            return Err("Synthetic Foundation object budget exceeded.".into());
        };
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

    /// A new `NSNotification` the app makes or posts, at +1. As Foundation's,
    /// it keeps its name, object, and userInfo; Ycode retains those that are
    /// Foundation objects and releases them when the notification goes.
    pub fn new_notification(&mut self, name: Vec<u8>, name_string: u64, object: u64, user_info: u64) -> Result<u64, String> {
        self.retain_notification_parts([name_string, object, user_info]);
        self.alloc(
            SyntheticObjectKind::Service(crate::simulator_services::ServiceObject::AppNotification {
                name,
                name_string,
                object,
                user_info,
            }),
            false,
        )
    }

    /// Retains a notification's name, object, and userInfo where they are
    /// Foundation objects (the app's own objects are not retained).
    pub fn retain_notification_parts(&mut self, parts: [u64; 3]) {
        let mut parts = parts;
        parts.sort_unstable();
        for (index, &part) in parts.iter().enumerate() {
            if part != 0 && (index == 0 || parts[index - 1] != part) {
                self.retain(part);
            }
        }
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

    pub fn held_by_container(&self, address: u64) -> bool {
        self.objects.iter().any(|(&holder, object)| {
            holder != address && members(&object.kind).contains(&address)
        })
    }

    /// An app object whose last outside reference went while a container
    /// holds it: the container's reference is the one left.
    pub fn adopt(&mut self, address: u64) {
        self.adopted.insert(address);
    }

    /// The app's objects that freed containers held last, to release.
    pub fn take_released_guests(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.released_guests)
    }

    /// A container dropped `address`: if only containers kept it alive and
    /// none holds it now, it goes.
    pub fn disown(&mut self, address: u64) {
        if self.adopted.contains(&address) && !self.held_by_container(address) {
            self.adopted.remove(&address);
            if self.objects.contains_key(&address) {
                self.release(address);
            } else {
                self.released_guests.push(address);
            }
        }
    }

    /// A container let go of `removed` (removeObject:, removeAllObjects,
    /// replacing a value, ...): each object that only containers kept alive
    /// goes if no container holds it now.
    pub fn disown_all(&mut self, mut removed: Vec<u64>) {
        removed.sort_unstable();
        removed.dedup();
        for item in removed {
            self.disown(item);
        }
    }

    pub fn release(&mut self, address: u64) -> bool {
        let Some(object) = self.objects.get_mut(&address) else {
            return false;
        };
        if !object.immortal {
            if object.refcount <= 1 {
                // Foundation containers retain their members, so a member's
                // last release while a container holds it leaves the
                // container's reference.
                if self.held_by_container(address) {
                    self.adopted.insert(address);
                    return true;
                }
                let object = self.objects.remove(&address).unwrap();
                let mut children = match object.kind {
                    SyntheticObjectKind::View {
                        layer,
                        background_color,
                        ..
                    } => vec![layer.unwrap_or(0), background_color],
                    SyntheticObjectKind::ViewController { view } => vec![view],
                    // A notification owns its Foundation name, object, and
                    // userInfo (see `retain_notification_parts`).
                    SyntheticObjectKind::Service(crate::simulator_services::ServiceObject::AppNotification {
                        name_string,
                        object,
                        user_info,
                        ..
                    }) => [name_string, object, user_info]
                        .into_iter()
                        .filter(|part| self.objects.contains_key(part))
                        .collect(),
                    ref kind => members(kind)
                        .into_iter()
                        .filter(|member| self.adopted.contains(member))
                        .collect(),
                };
                self.adopted.remove(&address);
                self.free_addresses.push_back(address);
                children.sort_unstable();
                children.dedup();
                for child in children.into_iter().filter(|&child| child != 0) {
                    if self.objects.contains_key(&child) {
                        self.adopted.remove(&child);
                        self.release(child);
                    } else if self.adopted.contains(&child) && !self.held_by_container(child) {
                        // An app object: the simulator releases it.
                        self.adopted.remove(&child);
                        self.released_guests.push(child);
                    }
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
    // NSError user-info keys.
    ("_NSLocalizedDescriptionKey", b"NSLocalizedDescription"),
    ("_NSLocalizedFailureReasonErrorKey", b"NSLocalizedFailureReason"),
    ("_NSLocalizedRecoverySuggestionErrorKey", b"NSLocalizedRecoverySuggestion"),
    ("_NSLocalizedRecoveryOptionsErrorKey", b"NSLocalizedRecoveryOptions"),
    ("_NSLocalizedFailureErrorKey", b"NSLocalizedFailure"),
    ("_NSUnderlyingErrorKey", b"NSUnderlyingError"),
    ("_NSMultipleUnderlyingErrorsKey", b"NSMultipleUnderlyingErrorsKey"),
    ("_NSDebugDescriptionErrorKey", b"NSDebugDescription"),
    ("_NSFilePathErrorKey", b"NSFilePath"),
    ("_NSURLErrorKey", b"NSURL"),
    ("_NSHelpAnchorErrorKey", b"NSHelpAnchor"),
    ("_NSStringEncodingErrorKey", b"NSStringEncodingErrorKey"),
    ("_NSCocoaErrorDomain", b"NSCocoaErrorDomain"),
    ("_NSPOSIXErrorDomain", b"NSPOSIXErrorDomain"),
    ("_NSOSStatusErrorDomain", b"NSOSStatusErrorDomain"),
    ("_NSMachErrorDomain", b"NSMachErrorDomain"),
    // Key-value observing change dictionary keys.
    ("_NSKeyValueChangeKindKey", b"kind"),
    ("_NSKeyValueChangeNewKey", b"new"),
    ("_NSKeyValueChangeOldKey", b"old"),
    ("_NSKeyValueChangeIndexesKey", b"indexes"),
    ("_NSKeyValueChangeNotificationIsPriorKey", b"notificationIsPrior"),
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
        "_UIKeyboardDidShowNotification",
        b"UIKeyboardDidShowNotification",
    ),
    (
        "_UIKeyboardDidHideNotification",
        b"UIKeyboardDidHideNotification",
    ),
    (
        "_UIKeyboardDidChangeFrameNotification",
        b"UIKeyboardDidChangeFrameNotification",
    ),
    (
        "_UIKeyboardAnimationCurveUserInfoKey",
        b"UIKeyboardAnimationCurveUserInfoKey",
    ),
    (
        "_UIKeyboardCenterBeginUserInfoKey",
        b"UIKeyboardCenterBeginUserInfoKey",
    ),
    (
        "_UIKeyboardCenterEndUserInfoKey",
        b"UIKeyboardCenterEndUserInfoKey",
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
        "_UIApplicationOpenURLOptionUniversalLinksOnly",
        b"UIApplicationOpenURLOptionUniversalLinksOnly",
    ),
    (
        "_UIApplicationOpenURLOptionsSourceApplicationKey",
        b"UIApplicationOpenURLOptionsSourceApplicationKey",
    ),
    (
        "_UIApplicationOpenURLOptionsOpenInPlaceKey",
        b"UIApplicationOpenURLOptionsOpenInPlaceKey",
    ),
    (
        "_UIApplicationOpenURLOptionsAnnotationKey",
        b"UIApplicationOpenURLOptionsAnnotationKey",
    ),
    ("_UIApplicationLaunchOptionsURLKey", b"UIApplicationLaunchOptionsURLKey"),
    (
        "_UIApplicationLaunchOptionsSourceApplicationKey",
        b"UIApplicationLaunchOptionsSourceApplicationKey",
    ),
    (
        "_UIApplicationLaunchOptionsUserActivityDictionaryKey",
        b"UIApplicationLaunchOptionsUserActivityDictionaryKey",
    ),
    (
        "_UIApplicationLaunchOptionsUserActivityTypeKey",
        b"UIApplicationLaunchOptionsUserActivityTypeKey",
    ),
    ("_NSUserActivityTypeBrowsingWeb", b"NSUserActivityTypeBrowsingWeb"),
    (
        "_UIContentSizeCategoryExtraSmall",
        b"UICTContentSizeCategoryXS",
    ),
    ("_UIContentSizeCategorySmall", b"UICTContentSizeCategoryS"),
    ("_UIContentSizeCategoryMedium", b"UICTContentSizeCategoryM"),
    ("_UIContentSizeCategoryLarge", b"UICTContentSizeCategoryL"),
    (
        "_UIContentSizeCategoryExtraLarge",
        b"UICTContentSizeCategoryXL",
    ),
    (
        "_UIContentSizeCategoryExtraExtraLarge",
        b"UICTContentSizeCategoryXXL",
    ),
    (
        "_UIContentSizeCategoryExtraExtraExtraLarge",
        b"UICTContentSizeCategoryXXXL",
    ),
    (
        "_UIContentSizeCategoryAccessibilityMedium",
        b"UICTContentSizeCategoryAccessibilityM",
    ),
    (
        "_UIContentSizeCategoryAccessibilityLarge",
        b"UICTContentSizeCategoryAccessibilityL",
    ),
    (
        "_UIContentSizeCategoryAccessibilityExtraLarge",
        b"UICTContentSizeCategoryAccessibilityXL",
    ),
    (
        "_UIContentSizeCategoryAccessibilityExtraExtraLarge",
        b"UICTContentSizeCategoryAccessibilityXXL",
    ),
    (
        "_UIContentSizeCategoryAccessibilityExtraExtraExtraLarge",
        b"UICTContentSizeCategoryAccessibilityXXXL",
    ),
    (
        "_UIContentSizeCategoryUnspecified",
        b"UICTContentSizeCategoryUnspecified",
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
    ("_kCGColorSpaceSRGB", b"kCGColorSpaceSRGB"),
    ("_kCGColorSpaceExtendedSRGB", b"kCGColorSpaceExtendedSRGB"),
    ("_kCGImagePropertyHasAlpha", b"HasAlpha"),
    ("_kCGImagePropertyOrientation", b"Orientation"),
    ("_kCGImagePropertyPixelHeight", b"PixelHeight"),
    ("_kCGImagePropertyPixelWidth", b"PixelWidth"),
    (
        "_NSURLContentModificationDateKey",
        b"NSURLContentModificationDateKey",
    ),
    ("_kCACornerCurveCircular", b"circular"),
    ("_kCACornerCurveContinuous", b"continuous"),
    (
        "_UISceneWillConnectNotification",
        b"UISceneWillConnectNotification",
    ),
    (
        "_UISceneDidActivateNotification",
        b"UISceneDidActivateNotification",
    ),
    (
        "_UISceneWillDeactivateNotification",
        b"UISceneWillDeactivateNotification",
    ),
    (
        "_UISceneDidDisconnectNotification",
        b"UISceneDidDisconnectNotification",
    ),
    (
        "_UIAccessibilitySpeechAttributeLanguage",
        b"UIAccessibilitySpeechAttributeLanguage",
    ),
    (
        "_UIAccessibilitySpeechAttributeQueueAnnouncement",
        b"UIAccessibilitySpeechAttributeQueueAnnouncement",
    ),
    (
        "_UIAccessibilitySpeechAttributeSpellOut",
        b"UIAccessibilitySpeechAttributeSpellOut",
    ),
    ("_UITextContentTypeName", b"name"),
    ("_UITextContentTypeNamePrefix", b"namePrefix"),
    ("_UITextContentTypeGivenName", b"givenName"),
    ("_UITextContentTypeMiddleName", b"middleName"),
    ("_UITextContentTypeFamilyName", b"familyName"),
    ("_UITextContentTypeNameSuffix", b"nameSuffix"),
    ("_UITextContentTypeNickname", b"nickname"),
    ("_UITextContentTypeJobTitle", b"jobTitle"),
    ("_UITextContentTypeOrganizationName", b"organizationName"),
    ("_UITextContentTypeLocation", b"location"),
    ("_UITextContentTypeFullStreetAddress", b"fullStreetAddress"),
    ("_UITextContentTypeStreetAddressLine1", b"streetAddressLine1"),
    ("_UITextContentTypeStreetAddressLine2", b"streetAddressLine2"),
    ("_UITextContentTypeAddressCity", b"addressCity"),
    ("_UITextContentTypeAddressState", b"addressState"),
    ("_UITextContentTypeAddressCityAndState", b"addressCityAndState"),
    ("_UITextContentTypeSublocality", b"sublocality"),
    ("_UITextContentTypeCountryName", b"countryName"),
    ("_UITextContentTypePostalCode", b"postalCode"),
    ("_UITextContentTypeTelephoneNumber", b"telephoneNumber"),
    ("_UITextContentTypeEmailAddress", b"emailAddress"),
    ("_UITextContentTypeURL", b"URL"),
    ("_UITextContentTypeCreditCardNumber", b"creditCardNumber"),
    ("_UITextContentTypeUsername", b"username"),
    ("_UITextContentTypePassword", b"password"),
    ("_UITextContentTypeNewPassword", b"newPassword"),
    ("_UITextContentTypeOneTimeCode", b"oneTimeCode"),
    ("_kIOSurfaceAllocSize", b"IOSurfaceAllocSize"),
    ("_kIOSurfaceBytesPerElement", b"IOSurfaceBytesPerElement"),
    ("_kIOSurfaceBytesPerRow", b"IOSurfaceBytesPerRow"),
    ("_kIOSurfaceColorSpace", b"IOSurfaceColorSpace"),
    ("_kIOSurfaceHeight", b"IOSurfaceHeight"),
    ("_kIOSurfacePixelFormat", b"IOSurfacePixelFormat"),
    ("_kIOSurfaceWidth", b"IOSurfaceWidth"),
    (
        "_MTLCommandBufferEncoderInfoErrorKey",
        b"MTLCommandBufferEncoderInfoErrorKey",
    ),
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
            | "_atanf"
            | "_atan2f"
            | "_tanhf"
            | "_expf"
            | "_exp2f"
            | "_log2f"
            | "_powf"
            | "_fmodf"
            | "_hypotf"
            | "_nan"
            | "_nanf"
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
                "_nan" => Some(f64::NAN),
                _ => None,
            };
            if let Some(val) = f64_res {
                vectors[0] = [0; 16];
                vectors[0][..8].copy_from_slice(&val.to_le_bytes());
                return true;
            }
            let f32_res = match name {
                "_nanf" => Some(f32::NAN),
                "_sinf" => Some(s0.sin()),
                "_cosf" => Some(s0.cos()),
                "_tanf" => Some(s0.tan()),
                "_asinf" => Some(s0.asin()),
                "_acosf" => Some(s0.acos()),
                "_atanf" => Some(s0.atan()),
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

/// An open guest file descriptor: a read-only bundle file or device whose bytes
/// are held in `bytes`, or an entry of the writable app container.
pub struct GuestFile {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    pub pos: usize,
    pub is_dir: bool,
    /// Container inode whose bytes back this descriptor instead of `bytes`.
    pub node: Option<u64>,
    /// Guest path of a descriptor in the container namespace (the container and
    /// the directories above it) rather than a host bundle path.
    pub guest_path: Option<String>,
    pub readable: bool,
    pub writable: bool,
    pub append: bool,
}

impl GuestFile {
    fn read_only(path: PathBuf, bytes: Vec<u8>, is_dir: bool) -> Self {
        Self {
            path,
            bytes,
            pos: 0,
            is_dir,
            node: None,
            guest_path: None,
            readable: true,
            writable: false,
            append: false,
        }
    }
}

/// Where a guest path resolves: a virtual device, the writable container, a
/// read-only directory above it, or a candidate inside the read-only bundle.
enum GuestTarget {
    Device(String),
    Container { path: String, trailing: bool },
    Ancestor(String),
    Bundle { candidate: PathBuf, root: PathBuf },
    Missing,
}

struct DirStream {
    fd: i32,
    entries: Vec<(Vec<u8>, u64, u8)>,
    next: usize,
}

const AT_FDCWD: i32 = -2;
const W_OK: i32 = 2;
const UMASK: u16 = 0o022;

pub struct GuestSocket {
    pub domain: i32,
    /// `SOCK_STREAM`, `SOCK_DGRAM`, or another socket type.
    pub kind: i32,
    pub nonblocking: bool,
    /// The host socket behind an Internet stream socket, once it connects or
    /// listens.
    pub host: Option<Box<crate::simulator_net::HostSocket>>,
    pub bound_addr: Vec<u8>,
    pub listening: bool,
    pub shutdown_read: bool,
    pub shutdown_write: bool,
}

pub enum GuestFdKind {
    PipeRead(usize),
    PipeWrite(usize),
    Kqueue(BTreeMap<(i32, i16), KqueueReadWatch>),
    Socket(GuestSocket),
}

pub struct KqueueReadWatch {
    enabled: bool,
    user_data: u64,
    /// `EV_CLEAR`: report a host socket again only after its state changes.
    clear: bool,
    /// `EV_ONESHOT`: delete the watch once it fires.
    oneshot: bool,
    /// `EV_DISPATCH`: disable the watch once it fires.
    dispatch: bool,
    /// The readiness generation an `EV_CLEAR` watch last reported.
    reported: Option<u64>,
}

pub const KEVENT_BYTES: usize = 32;
pub const AF_UNIX: i32 = 1;
pub const AF_INET: i32 = 2;
pub const AF_INET6: i32 = 30;

#[derive(Default)]
pub struct GuestVfs {
    next_fd: i32,
    next_ephemeral_port: u16,
    pub files: BTreeMap<i32, GuestFile>,
    pub extra_fds: BTreeMap<i32, GuestFdKind>,
    pub pipes: Vec<VecDeque<u8>>,
    pub container: Container,
    dir_streams: BTreeMap<u64, DirStream>,
    next_temp: u64,
    pub net: crate::simulator_net::NetState,
    /// The working directory relative paths start from, when it is in the
    /// container (`ycode tool`). Otherwise they resolve in the bundle.
    pub cwd: Option<String>,
}

impl GuestVfs {
    pub fn new() -> Self {
        Self {
            next_fd: 3,
            next_ephemeral_port: 49152,
            files: BTreeMap::new(),
            extra_fds: BTreeMap::new(),
            pipes: Vec::new(),
            container: Container::new(),
            dir_streams: BTreeMap::new(),
            next_temp: 0,
            net: crate::simulator_net::NetState::default(),
            cwd: None,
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

    pub fn alloc_socket(&mut self, domain: i32, kind: i32) -> Result<i32, i32> {
        if !matches!(domain, AF_UNIX | AF_INET | AF_INET6) {
            return Err(47); // EAFNOSUPPORT
        }
        Ok(self.insert_socket(domain, kind, None))
    }

    /// Adds a socket to the file table, as `socket` or `accept` does.
    pub fn insert_socket(
        &mut self,
        domain: i32,
        kind: i32,
        host: Option<Box<crate::simulator_net::HostSocket>>,
    ) -> i32 {
        let fd = self.next_fd;
        self.next_fd += 1;
        self.extra_fds.insert(
            fd,
            GuestFdKind::Socket(GuestSocket {
                domain,
                kind,
                nonblocking: false,
                host,
                bound_addr: Vec::new(),
                listening: false,
                shutdown_read: false,
                shutdown_write: false,
            }),
        );
        fd
    }

    pub fn bind_socket(&mut self, fd: i32, addr: &[u8]) -> Result<(), i32> {
        let next_port = self.next_ephemeral_port;
        let Some(GuestFdKind::Socket(socket)) = self.extra_fds.get_mut(&fd) else {
            return Err(9); // EBADF
        };
        let mut bound = addr.to_vec();
        let mut allocated_port = false;
        match socket.domain {
            AF_INET if bound.len() >= 16 => {
                bound[0] = 16;
                bound[1] = AF_INET as u8;
                if bound[2] == 0 && bound[3] == 0 {
                    bound[2..4].copy_from_slice(&next_port.to_be_bytes());
                    allocated_port = true;
                }
            }
            AF_INET6 if bound.len() >= 28 => {
                bound[0] = 28;
                bound[1] = AF_INET6 as u8;
                if bound[2] == 0 && bound[3] == 0 {
                    bound[2..4].copy_from_slice(&next_port.to_be_bytes());
                    allocated_port = true;
                }
            }
            AF_UNIX if !bound.is_empty() => {}
            _ => return Err(22), // EINVAL
        }
        // Internet stream sockets listen on the host, which assigns the port.
        // std binds and listens in one step, so this happens at bind time; a
        // later connect replaces the listener.
        if socket.kind == crate::simulator_net::SOCK_STREAM
            && let Some(address) = crate::simulator_net::decode_sockaddr(addr)
        {
            match crate::simulator_net::HostSocket::listen(address) {
                Ok(host) => {
                    if let Some(local) = host.local_addr() {
                        socket.bound_addr = crate::simulator_net::encode_sockaddr(local);
                    }
                    socket.host = Some(Box::new(host));
                    return Ok(());
                }
                Err(error) if error.kind() == std::io::ErrorKind::AddrInUse => {
                    return Err(crate::simulator_net::EADDRINUSE);
                }
                // Hosts that refuse to listen keep the virtual socket.
                Err(_) => {}
            }
        }
        socket.bound_addr = bound;
        if allocated_port {
            self.next_ephemeral_port = if next_port == u16::MAX {
                49152
            } else {
                next_port + 1
            };
        }
        Ok(())
    }

    pub fn listen_socket(&mut self, fd: i32) -> Result<(), i32> {
        let Some(GuestFdKind::Socket(socket)) = self.extra_fds.get_mut(&fd) else {
            return Err(9); // EBADF
        };
        socket.listening = true;
        Ok(())
    }

    pub fn socket_name(&self, fd: i32) -> Result<Vec<u8>, i32> {
        let Some(GuestFdKind::Socket(socket)) = self.extra_fds.get(&fd) else {
            return Err(9); // EBADF
        };
        if let Some(local) = socket.host.as_ref().and_then(|host| host.local_addr()) {
            return Ok(crate::simulator_net::encode_sockaddr(local));
        }
        if !socket.bound_addr.is_empty() {
            return Ok(socket.bound_addr.clone());
        }
        match socket.domain {
            AF_INET => {
                let mut addr = vec![0_u8; 16];
                addr[0] = 16;
                addr[1] = AF_INET as u8;
                Ok(addr)
            }
            AF_INET6 => {
                let mut addr = vec![0_u8; 28];
                addr[0] = 28;
                addr[1] = AF_INET6 as u8;
                Ok(addr)
            }
            _ => Ok(vec![2, socket.domain as u8]),
        }
    }

    pub fn shutdown_socket(&mut self, fd: i32, how: i32) -> Result<(), i32> {
        let Some(GuestFdKind::Socket(socket)) = self.extra_fds.get_mut(&fd) else {
            return Err(9); // EBADF
        };
        if let Some(host) = socket.host.as_mut() {
            if !(0..=2).contains(&how) {
                return Err(22);
            }
            host.shutdown(how != 1, how != 0);
        }
        match how {
            0 => socket.shutdown_read = true,
            1 => socket.shutdown_write = true,
            2 => {
                socket.shutdown_read = true;
                socket.shutdown_write = true;
            }
            _ => return Err(22),
        }
        Ok(())
    }

    pub fn close_fd(&mut self, fd: i32) {
        if let Some(ino) = self.files.remove(&fd).and_then(|file| file.node) {
            self.container.flush(ino);
            let still_open = self.files.values().any(|file| file.node == Some(ino));
            self.container.collect(ino, still_open);
        }
        self.extra_fds.remove(&fd);
        for entry in self.extra_fds.values_mut() {
            if let GuestFdKind::Kqueue(watches) = entry {
                watches.retain(|&(watched_fd, _), _| watched_fd != fd);
            }
        }
    }

    pub fn update_kqueue(&mut self, queue: i32, change: &[u8; KEVENT_BYTES]) -> Result<(), i32> {
        let ident = u64::from_le_bytes(change[..8].try_into().unwrap());
        let fd = i32::try_from(ident).map_err(|_| 9)?;
        let filter = i16::from_le_bytes(change[8..10].try_into().unwrap());
        let flags = u16::from_le_bytes(change[10..12].try_into().unwrap());
        if !matches!(filter, -1 | -2) || flags & !0x00ff != 0 {
            return Err(22); // EINVAL
        }
        let valid_target = matches!(
            (filter, self.extra_fds.get(&fd)),
            (-1, Some(GuestFdKind::PipeRead(_) | GuestFdKind::Socket(_)))
                | (-2, Some(GuestFdKind::PipeWrite(_) | GuestFdKind::Socket(_)))
        );
        if !valid_target {
            return Err(9); // EBADF
        }
        let Some(GuestFdKind::Kqueue(watches)) = self.extra_fds.get_mut(&queue) else {
            return Err(9);
        };
        let key = (fd, filter);
        if flags & 2 != 0 {
            watches.remove(&key).ok_or(2)?;
            return Ok(());
        }
        if flags & 1 != 0 {
            let user_data = u64::from_le_bytes(change[24..32].try_into().unwrap());
            watches.insert(
                key,
                KqueueReadWatch {
                    enabled: true,
                    user_data,
                    clear: flags & 0x20 != 0,
                    oneshot: flags & 0x10 != 0,
                    dispatch: flags & 0x80 != 0,
                    reported: None,
                },
            );
        }
        let watch = watches.get_mut(&key).ok_or(2)?;
        if flags & 0x000c != 0 {
            watch.enabled = flags & 8 == 0;
        }
        Ok(())
    }

    pub fn kqueue_read_events(
        &self,
        queue: i32,
    ) -> Result<impl Iterator<Item = [u8; KEVENT_BYTES]>, i32> {
        Ok(self.kqueue_ready(queue)?.into_iter().map(|(_, event, _)| event))
    }

    /// Returns up to `limit` pending events and records them as delivered for
    /// `EV_CLEAR`, `EV_ONESHOT`, and `EV_DISPATCH` watches.
    pub fn kqueue_take_events(
        &mut self,
        queue: i32,
        limit: usize,
    ) -> Result<Vec<[u8; KEVENT_BYTES]>, i32> {
        let mut ready = self.kqueue_ready(queue)?;
        ready.truncate(limit);
        let Some(GuestFdKind::Kqueue(watches)) = self.extra_fds.get_mut(&queue) else {
            return Err(9);
        };
        for (key, _, generation) in &ready {
            let Some(watch) = watches.get_mut(key) else {
                continue;
            };
            if watch.oneshot {
                watches.remove(key);
                continue;
            }
            if watch.dispatch {
                watch.enabled = false;
            }
            if watch.clear {
                watch.reported = *generation;
            }
        }
        Ok(ready.into_iter().map(|(_, event, _)| event).collect())
    }

    /// The watches of `queue` whose condition holds, with their events and,
    /// for host sockets, the readiness generation.
    #[allow(clippy::type_complexity)]
    fn kqueue_ready(
        &self,
        queue: i32,
    ) -> Result<Vec<((i32, i16), [u8; KEVENT_BYTES], Option<u64>)>, i32> {
        let Some(GuestFdKind::Kqueue(watches)) = self.extra_fds.get(&queue) else {
            return Err(9);
        };
        Ok(watches
            .iter()
            .filter_map(|(&(fd, filter), watch)| {
                if !watch.enabled {
                    return None;
                }
                let mut event = [0; KEVENT_BYTES];
                event[..8].copy_from_slice(&(fd as u64).to_le_bytes());
                event[8..10].copy_from_slice(&filter.to_le_bytes());
                event[24..32].copy_from_slice(&watch.user_data.to_le_bytes());
                match self.extra_fds.get(&fd) {
                    Some(GuestFdKind::PipeRead(pipe)) if filter == -1 => {
                        let bytes = self.pipes[*pipe].len();
                        let closed = !self.extra_fds.values().any(
                            |entry| matches!(entry, GuestFdKind::PipeWrite(other) if other == pipe),
                        );
                        if bytes == 0 && !closed {
                            return None;
                        }
                        if closed {
                            event[10..12].copy_from_slice(&0x8000_u16.to_le_bytes());
                        } // EV_EOF
                        event[16..24].copy_from_slice(&(bytes as u64).to_le_bytes());
                        Some(((fd, filter), event, None))
                    }
                    Some(GuestFdKind::Socket(GuestSocket {
                        host: Some(host), ..
                    })) => {
                        let readiness = if filter == -1 {
                            host.read_readiness()
                        } else {
                            host.write_readiness()
                        }?;
                        if watch.clear && watch.reported == Some(readiness.generation) {
                            return None;
                        }
                        if readiness.eof {
                            event[10..12].copy_from_slice(&0x8000_u16.to_le_bytes());
                            event[12..16]
                                .copy_from_slice(&(readiness.error as u32).to_le_bytes());
                        }
                        event[16..24].copy_from_slice(&readiness.data.to_le_bytes());
                        Some(((fd, filter), event, Some(readiness.generation)))
                    }
                    _ => None,
                }
            })
            .collect())
    }

    fn locate(
        &self,
        dir_fd: i32,
        requested: &str,
        bundle_root: Option<&Path>,
    ) -> Result<GuestTarget, i32> {
        if requested.is_empty() {
            return Err(ENOENT);
        }
        if matches!(requested, "/dev/urandom" | "/dev/random" | "/dev/null") {
            return Ok(GuestTarget::Device(requested.to_owned()));
        }
        let absolute = requested.starts_with('/');
        let dir = if absolute || dir_fd == AT_FDCWD {
            None
        } else {
            let dir = self.files.get(&dir_fd).ok_or(EBADF)?;
            if !dir.is_dir {
                return Err(ENOTDIR);
            }
            Some(dir)
        };
        let guest = match dir {
            None if absolute => Some(requested.to_owned()),
            Some(dir) => dir
                .guest_path
                .as_ref()
                .map(|base| format!("{base}/{requested}")),
            None => self.cwd.as_ref().map(|cwd| format!("{cwd}/{requested}")),
        };
        if let Some(guest) = guest {
            let (path, trailing) = normalize_guest_path(&guest);
            let in_bundle = bundle_root.is_some_and(|root| {
                let root = path_to_guest_posix(root);
                path.strip_prefix(root.trim_end_matches('/'))
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            });
            if !in_bundle && is_container_path(&path) {
                return Ok(GuestTarget::Container { path, trailing });
            }
            if !in_bundle && is_container_ancestor(&path) {
                return Ok(GuestTarget::Ancestor(path));
            }
            if dir.is_some() || (!absolute && self.cwd.is_some()) {
                return Ok(GuestTarget::Missing);
            }
        }
        let Some(root) = bundle_root else {
            return Ok(GuestTarget::Missing);
        };
        let base = dir.map_or_else(|| root.to_path_buf(), |dir| dir.path.clone());
        Ok(GuestTarget::Bundle {
            candidate: resolve_guest_bundle_path(&base, root, requested),
            root: root.to_path_buf(),
        })
    }

    /// `openat` with Darwin flags: container entries honor `O_CREAT`, `O_EXCL`,
    /// `O_TRUNC` and `O_APPEND`; the bundle and the directories above the
    /// container are read-only.
    pub fn open_with(
        &mut self,
        dir_fd: i32,
        requested: &str,
        flags: i32,
        mode: u16,
        bundle_root: Option<&Path>,
    ) -> Result<i32, i32> {
        let access = flags & O_ACCMODE;
        let writable = match access {
            O_RDONLY => false,
            O_WRONLY | O_RDWR => true,
            _ => return Err(EINVAL),
        };
        let exclusive = flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL;
        let mut file = match self.locate(dir_fd, requested, bundle_root)? {
            GuestTarget::Device(name) => {
                let bytes = if name == "/dev/null" {
                    Vec::new()
                } else {
                    let mut state = 0x9e37_79b9_7f4a_7c15_u64
                        ^ (self.next_fd as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9);
                    let mut out = vec![0_u8; 4096];
                    for chunk in out.chunks_mut(8) {
                        state = state
                            .wrapping_mul(6_364_136_223_846_793_005)
                            .wrapping_add(1_442_695_040_888_963_407);
                        chunk.copy_from_slice(&state.to_le_bytes());
                    }
                    out
                };
                GuestFile::read_only(PathBuf::from(name), bytes, false)
            }
            GuestTarget::Container { path, trailing } => {
                let ino = match self.container.lookup(&path) {
                    Ok(_) if exclusive => return Err(EEXIST),
                    Ok(ino) => ino,
                    Err(ENOENT) if flags & O_CREAT != 0 => {
                        if trailing {
                            return Err(EISDIR);
                        }
                        self.container.create_file(&path, mode & 0o777 & !UMASK)?
                    }
                    Err(error) => return Err(error),
                };
                let is_dir = self.container.is_dir(ino);
                if is_dir && writable {
                    return Err(EISDIR);
                }
                if !is_dir && (trailing || flags & O_DIRECTORY != 0) {
                    return Err(ENOTDIR);
                }
                if !is_dir && writable && flags & O_TRUNC != 0 {
                    self.container.truncate(ino, 0)?;
                }
                let mut file = GuestFile::read_only(PathBuf::from(&path), Vec::new(), is_dir);
                file.node = Some(ino);
                file.guest_path = Some(path);
                file
            }
            GuestTarget::Ancestor(path) => {
                if exclusive {
                    return Err(EEXIST);
                }
                if writable {
                    return Err(EISDIR);
                }
                let mut file = GuestFile::read_only(PathBuf::from(&path), Vec::new(), true);
                file.guest_path = Some(path);
                file
            }
            GuestTarget::Bundle { candidate, root } => {
                let Ok(canon) = bundle_canonical(&candidate, &root) else {
                    return Err(bundle_create_error(&candidate, &root, flags & O_CREAT != 0));
                };
                if exclusive {
                    return Err(EEXIST);
                }
                let metadata = fs::metadata(&canon).map_err(|_| ENOENT)?;
                let is_dir = metadata.is_dir();
                if writable || flags & O_TRUNC != 0 {
                    return Err(if is_dir { EISDIR } else { EACCES });
                }
                if !is_dir && flags & O_DIRECTORY != 0 {
                    return Err(ENOTDIR);
                }
                let bytes = if is_dir {
                    Vec::new()
                } else {
                    if !metadata.is_file() {
                        return Err(EACCES);
                    }
                    let used = self
                        .files
                        .values()
                        .map(|file| file.bytes.len())
                        .sum::<usize>();
                    let available = MAX_OPEN_FILE_BYTES.saturating_sub(used);
                    if metadata.len() > available as u64 {
                        return Err(EFBIG);
                    }
                    let mut bytes = Vec::new();
                    fs::File::open(&canon)
                        .map_err(|_| 5_i32)?
                        .take(available as u64 + 1)
                        .read_to_end(&mut bytes)
                        .map_err(|_| 5_i32)?;
                    if bytes.len() > available {
                        return Err(EFBIG);
                    }
                    bytes
                };
                GuestFile::read_only(canon, bytes, is_dir)
            }
            GuestTarget::Missing => return Err(ENOENT),
        };
        file.readable = access != O_WRONLY;
        file.writable = writable;
        file.append = flags & O_APPEND != 0;
        let fd = self.next_fd;
        self.next_fd += 1;
        self.files.insert(fd, file);
        Ok(fd)
    }

    /// `fstatat`/`stat`/`lstat` into a Darwin `struct stat` (the container has no
    /// symbolic links, so `lstat` matches `stat`).
    pub fn stat_at(
        &self,
        dir_fd: i32,
        requested: &str,
        bundle_root: Option<&Path>,
        out: &mut [u8],
    ) -> Result<(), i32> {
        self.stat_info_at(dir_fd, requested, bundle_root)?.write_darwin(out);
        Ok(())
    }

    /// What `stat` reports for a guest path.
    pub fn stat_info_at(
        &self,
        dir_fd: i32,
        requested: &str,
        bundle_root: Option<&Path>,
    ) -> Result<StatInfo, i32> {
        Ok(match self.locate(dir_fd, requested, bundle_root)? {
            GuestTarget::Device(_) => StatInfo::device(),
            GuestTarget::Container { path, trailing } => {
                let ino = self.container.lookup(&path)?;
                if trailing && !self.container.is_dir(ino) {
                    return Err(ENOTDIR);
                }
                self.container.stat(ino).ok_or(ENOENT)?
            }
            GuestTarget::Ancestor(_) => StatInfo::directory(),
            GuestTarget::Bundle { candidate, root } => {
                let canon = bundle_canonical(&candidate, &root)?;
                let metadata = fs::metadata(&canon).map_err(|_| ENOENT)?;
                let size = if metadata.is_dir() { 0 } else { metadata.len() };
                StatInfo::read_only(metadata.is_dir(), size, host_inode(&canon))
            }
            GuestTarget::Missing => return Err(ENOENT),
        })
    }

    pub fn fstat_fd(&self, fd: i32, out: &mut [u8]) -> Result<(), i32> {
        let file = self.files.get(&fd).ok_or(EBADF)?;
        let info = match (file.node, &file.guest_path) {
            (Some(ino), _) => self.container.stat(ino).ok_or(EBADF)?,
            (None, Some(_)) => StatInfo::directory(),
            (None, None) if file.path.starts_with("/dev") => StatInfo::device(),
            (None, None) => {
                StatInfo::read_only(file.is_dir, file.bytes.len() as u64, host_inode(&file.path))
            }
        };
        info.write_darwin(out);
        Ok(())
    }

    /// The contents of the regular file at a guest path, in the container or the
    /// bundle, as Foundation's `...WithContentsOfFile:` methods read it.
    pub fn read_path(&mut self, requested: &str, bundle_root: Option<&Path>) -> Result<Vec<u8>, i32> {
        let fd = self.open_with(-2, requested, O_RDONLY, 0, bundle_root)?;
        let bytes = self.fd_contents(fd).map(<[u8]>::to_vec);
        self.close_fd(fd);
        bytes.ok_or(EISDIR)
    }

    /// Replaces the contents of the regular file at a guest path in the
    /// container, creating it, as `Data.write(to:)` does.
    pub fn write_path(&mut self, requested: &str, bytes: &[u8]) -> Result<(), i32> {
        let fd = self.open_with(-2, requested, O_WRONLY | O_CREAT | O_TRUNC, 0o644, None)?;
        let written = self.write_fd(fd, bytes, None);
        self.close_fd(fd);
        written.map(|_| ())
    }

    /// Bytes an open regular file currently holds, for `mmap`.
    pub fn fd_contents(&self, fd: i32) -> Option<&[u8]> {
        let file = self.files.get(&fd)?;
        Some(match file.node {
            Some(ino) => self.container.contents(ino),
            None => &file.bytes,
        })
    }

    /// `read`/`pread`: reads at the descriptor offset, or at `offset` without moving it.
    pub fn read_fd(
        &mut self,
        fd: i32,
        count: usize,
        offset: Option<usize>,
    ) -> Result<Vec<u8>, i32> {
        let file = self.files.get_mut(&fd).ok_or(EBADF)?;
        if !file.readable {
            return Err(EBADF);
        }
        if file.is_dir && file.guest_path.is_some() {
            return Err(EISDIR);
        }
        let bytes = match file.node {
            Some(ino) => self.container.contents(ino),
            None => &file.bytes,
        };
        let start = offset.unwrap_or(file.pos).min(bytes.len());
        let end = start.saturating_add(count).min(bytes.len());
        if offset.is_none() {
            file.pos = end.max(file.pos);
        }
        Ok(bytes[start..end].to_vec())
    }

    /// `write`/`pwrite`: `O_APPEND` descriptors always write at the end; devices
    /// discard the bytes.
    pub fn write_fd(&mut self, fd: i32, bytes: &[u8], offset: Option<usize>) -> Result<usize, i32> {
        let file = self.files.get_mut(&fd).ok_or(EBADF)?;
        if !file.writable {
            return Err(EBADF);
        }
        let Some(ino) = file.node else {
            return Ok(bytes.len());
        };
        let start = match offset {
            Some(offset) => offset,
            None if file.append => self.container.contents(ino).len(),
            None => file.pos,
        };
        let written = self.container.write(ino, start, bytes)?;
        if offset.is_none() {
            file.pos = start + written;
        }
        Ok(written)
    }

    pub fn seek_fd(&mut self, fd: i32, offset: i64, whence: i32) -> Result<u64, i32> {
        let file = self.files.get_mut(&fd).ok_or(EBADF)?;
        let size = match file.node {
            Some(ino) => self.container.contents(ino).len(),
            None => file.bytes.len(),
        };
        let base = match whence {
            0 => 0,
            1 => file.pos as i64,
            2 => size as i64,
            _ => return Err(EINVAL),
        };
        let next = base
            .checked_add(offset)
            .filter(|&next| next >= 0)
            .ok_or(EINVAL)?;
        file.pos = next as usize;
        Ok(next as u64)
    }

    pub fn truncate_fd(&mut self, fd: i32, len: i64) -> Result<(), i32> {
        let file = self.files.get(&fd).ok_or(EBADF)?;
        if !file.writable {
            return Err(EBADF);
        }
        let len = usize::try_from(len).map_err(|_| EINVAL)?;
        let ino = file.node.ok_or(EINVAL)?;
        self.container.truncate(ino, len)
    }

    pub fn sync_fd(&mut self, fd: i32) -> Result<(), i32> {
        let file = self.files.get(&fd).ok_or(EBADF)?;
        if let Some(ino) = file.node {
            self.container.flush(ino);
        }
        Ok(())
    }

    pub fn mkdir_at(
        &mut self,
        dir_fd: i32,
        requested: &str,
        mode: u16,
        bundle_root: Option<&Path>,
    ) -> Result<(), i32> {
        match self.locate(dir_fd, requested, bundle_root)? {
            GuestTarget::Container { path, .. } => self.container.mkdir(&path, mode & !UMASK),
            GuestTarget::Device(_) | GuestTarget::Ancestor(_) => Err(EEXIST),
            GuestTarget::Bundle { candidate, root } => {
                if bundle_canonical(&candidate, &root).is_ok() {
                    Err(EEXIST)
                } else {
                    Err(bundle_create_error(&candidate, &root, true))
                }
            }
            GuestTarget::Missing => Err(ENOENT),
        }
    }

    /// `unlinkat`: removes a file, or an empty directory when `remove_dir` is set
    /// (`rmdir`). Open descriptors keep an unlinked file's bytes until closed.
    pub fn unlink_at(
        &mut self,
        dir_fd: i32,
        requested: &str,
        remove_dir: bool,
        bundle_root: Option<&Path>,
    ) -> Result<(), i32> {
        match self.locate(dir_fd, requested, bundle_root)? {
            GuestTarget::Container { path, .. } if remove_dir => self.container.rmdir(&path),
            GuestTarget::Container { path, trailing } => {
                if trailing {
                    let ino = self.container.lookup(&path)?;
                    return Err(if self.container.is_dir(ino) {
                        EPERM
                    } else {
                        ENOTDIR
                    });
                }
                let ino = self.container.unlink(&path)?;
                let still_open = self.files.values().any(|file| file.node == Some(ino));
                self.container.collect(ino, still_open);
                Ok(())
            }
            GuestTarget::Device(_) | GuestTarget::Ancestor(_) => Err(EACCES),
            GuestTarget::Bundle { candidate, root } => {
                bundle_canonical(&candidate, &root)?;
                Err(EACCES)
            }
            GuestTarget::Missing => Err(ENOENT),
        }
    }

    pub fn rename_at(
        &mut self,
        from_fd: i32,
        from: &str,
        to_fd: i32,
        to: &str,
        bundle_root: Option<&Path>,
    ) -> Result<(), i32> {
        let source = self.locate(from_fd, from, bundle_root)?;
        let target = self.locate(to_fd, to, bundle_root)?;
        match (source, target) {
            (
                GuestTarget::Container { path: from, .. },
                GuestTarget::Container { path: to, .. },
            ) => {
                if let Some(replaced) = self.container.rename(&from, &to)? {
                    let still_open = self.files.values().any(|file| file.node == Some(replaced));
                    self.container.collect(replaced, still_open);
                }
                let prefix = format!("{from}/");
                for file in self.files.values_mut() {
                    if let Some(path) = &mut file.guest_path
                        && (*path == from || path.starts_with(&prefix))
                    {
                        *path = format!("{to}{}", &path[from.len()..]);
                        file.path = PathBuf::from(path.as_str());
                    }
                }
                Ok(())
            }
            (GuestTarget::Container { path, .. }, _) => {
                self.container.lookup(&path)?;
                Err(EACCES)
            }
            (GuestTarget::Bundle { candidate, root }, _) => {
                bundle_canonical(&candidate, &root)?;
                Err(EACCES)
            }
            (GuestTarget::Device(_) | GuestTarget::Ancestor(_), _) => Err(EACCES),
            (GuestTarget::Missing, _) => Err(ENOENT),
        }
    }

    /// `faccessat`: everything that exists is readable; only the container is writable.
    pub fn access_at(
        &self,
        dir_fd: i32,
        requested: &str,
        mode: i32,
        bundle_root: Option<&Path>,
    ) -> Result<(), i32> {
        let writable = match self.locate(dir_fd, requested, bundle_root)? {
            GuestTarget::Container { path, .. } => {
                self.container.lookup(&path)?;
                true
            }
            GuestTarget::Device(_) => true,
            GuestTarget::Ancestor(_) => false,
            GuestTarget::Bundle { candidate, root } => {
                bundle_canonical(&candidate, &root)?;
                false
            }
            GuestTarget::Missing => return Err(ENOENT),
        };
        if mode & W_OK != 0 && !writable {
            Err(EACCES)
        } else {
            Ok(())
        }
    }

    /// `realpath`: the canonical guest path of an existing file.
    pub fn real_path(&self, requested: &str, bundle_root: Option<&Path>) -> Result<String, i32> {
        match self.locate(AT_FDCWD, requested, bundle_root)? {
            GuestTarget::Container { path, trailing } => {
                let ino = self.container.lookup(&path)?;
                if trailing && !self.container.is_dir(ino) {
                    return Err(ENOTDIR);
                }
                Ok(path)
            }
            GuestTarget::Ancestor(path) | GuestTarget::Device(path) => Ok(path),
            GuestTarget::Bundle { candidate, root } => {
                Ok(path_to_guest_posix(&bundle_canonical(&candidate, &root)?))
            }
            GuestTarget::Missing => Err(ENOENT),
        }
    }

    /// `chdir` within the container, once a working directory is set.
    pub fn change_dir(&mut self, requested: &str) -> Result<(), i32> {
        if self.cwd.is_none() {
            return Ok(());
        }
        match self.locate(AT_FDCWD, requested, None)? {
            GuestTarget::Container { path, .. } => {
                let ino = self.container.lookup(&path)?;
                if !self.container.is_dir(ino) {
                    return Err(ENOTDIR);
                }
                self.cwd = Some(path);
                Ok(())
            }
            GuestTarget::Missing => Err(ENOENT),
            _ => Err(EACCES),
        }
    }

    /// `mkdtemp`: replaces the trailing `X`s of `template` with a deterministic
    /// unique suffix and creates that directory.
    pub fn make_temp_dir(
        &mut self,
        template: &str,
        bundle_root: Option<&Path>,
    ) -> Result<String, i32> {
        const ALPHABET: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
        let stem = template.trim_end_matches('X');
        let width = template.len() - stem.len();
        for _ in 0..1024 {
            let mut seed = self.next_temp;
            self.next_temp += 1;
            let mut path = stem.to_owned();
            for _ in 0..width {
                path.push(ALPHABET[(seed % ALPHABET.len() as u64) as usize] as char);
                seed /= ALPHABET.len() as u64;
            }
            match self.mkdir_at(AT_FDCWD, &path, 0o700, bundle_root) {
                Ok(()) => return Ok(path),
                Err(EEXIST) if width > 0 => continue,
                Err(error) => return Err(error),
            }
        }
        Err(EEXIST)
    }

    /// Starts a directory stream over an open directory descriptor, as
    /// `fdopendir` does. `handle` is the guest `DIR *` the stream is known by.
    pub fn open_dir_stream(&mut self, handle: u64, fd: i32) -> Result<(), i32> {
        let file = self.files.get(&fd).ok_or(EBADF)?;
        if !file.is_dir {
            return Err(ENOTDIR);
        }
        let mut entries = vec![
            (b".".to_vec(), file.node.unwrap_or(1), DT_DIR),
            (b"..".to_vec(), 1, DT_DIR),
        ];
        match (file.node, &file.guest_path) {
            (Some(_), Some(path)) => {
                for (name, ino, kind) in self.container.children(path) {
                    entries.push((name.into_bytes(), ino, kind));
                }
            }
            (_, Some(path)) => {
                // Directories above the container only lead toward it.
                let rest = CONTAINER_ROOT[path.len()..].trim_start_matches('/');
                if let Some(next) = rest.split('/').next() {
                    entries.push((next.as_bytes().to_vec(), 1, DT_DIR));
                }
            }
            (_, None) => {
                let mut listed: Vec<_> = fs::read_dir(&file.path)
                    .map_err(|_| ENOENT)?
                    .flatten()
                    .filter_map(|entry| {
                        let name = entry.file_name().into_string().ok()?;
                        let path = entry.path();
                        let kind = if path.is_dir() { DT_DIR } else { DT_REG };
                        Some((name.into_bytes(), host_inode(&path), kind))
                    })
                    .collect();
                listed.sort();
                entries.extend(listed);
            }
        }
        self.dir_streams.insert(
            handle,
            DirStream {
                fd,
                entries,
                next: 0,
            },
        );
        Ok(())
    }

    /// Next Darwin `struct dirent` of a stream, or `None` at its end.
    pub fn read_dir_stream(&mut self, handle: u64) -> Result<Option<[u8; DIRENT_BYTES]>, i32> {
        let stream = self.dir_streams.get_mut(&handle).ok_or(EBADF)?;
        let Some((name, ino, kind)) = stream.entries.get(stream.next) else {
            return Ok(None);
        };
        stream.next += 1;
        let mut dirent = [0_u8; DIRENT_BYTES];
        write_dirent(&mut dirent, *ino, stream.next as u64, name, *kind);
        Ok(Some(dirent))
    }

    pub fn rewind_dir_stream(&mut self, handle: u64) {
        if let Some(stream) = self.dir_streams.get_mut(&handle) {
            stream.next = 0;
        }
    }

    pub fn dir_stream_fd(&self, handle: u64) -> Option<i32> {
        self.dir_streams.get(&handle).map(|stream| stream.fd)
    }

    /// Ends a directory stream and closes its descriptor.
    pub fn close_dir_stream(&mut self, handle: u64) -> Result<(), i32> {
        let stream = self.dir_streams.remove(&handle).ok_or(EBADF)?;
        self.close_fd(stream.fd);
        Ok(())
    }
}

/// Canonical host path of a bundle candidate, confined to the bundle.
fn bundle_canonical(candidate: &Path, root: &Path) -> Result<PathBuf, i32> {
    fs::canonicalize(candidate)
        .ok()
        .filter(|canon| canon.starts_with(root))
        .ok_or(ENOENT) // never expose files outside the bundle
}

/// Error for creating a missing bundle entry: the bundle is read-only, so a
/// create inside an existing bundle directory is refused with `EACCES`.
fn bundle_create_error(candidate: &Path, root: &Path, creating: bool) -> i32 {
    let parent_exists = candidate
        .parent()
        .is_some_and(|parent| bundle_canonical(parent, root).is_ok_and(|parent| parent.is_dir()));
    if creating && parent_exists {
        EACCES
    } else {
        ENOENT
    }
}

/// Stable inode number for a host bundle path, distinct from container inodes.
fn host_inode(path: &Path) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in path.to_string_lossy().bytes() {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
    }
    hash | 1 << 63
}

/// Bounded guest heap backed by a single contiguous byte buffer with coalescing free-list reuse.
pub struct GuestHeap {
    base: u64,
    limit: usize,
    bytes: Vec<u8>,
    live: BTreeMap<u64, (usize, usize)>,
    free_by_offset: BTreeMap<usize, usize>,
    free_by_size: BTreeSet<(usize, usize)>,
}

impl GuestHeap {
    pub fn new(base: u64, limit: usize) -> Self {
        Self {
            base,
            limit,
            bytes: Vec::new(),
            live: BTreeMap::new(),
            free_by_offset: BTreeMap::new(),
            free_by_size: BTreeSet::new(),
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

    fn insert_free(&mut self, mut offset: usize, mut len: usize) {
        if len == 0 {
            return;
        }
        if let Some((&prev_off, &prev_len)) = self.free_by_offset.range(..offset).next_back()
            && prev_off + prev_len == offset
        {
            self.free_by_offset.remove(&prev_off);
            self.free_by_size.remove(&(prev_len, prev_off));
            offset = prev_off;
            len += prev_len;
        }
        if let Some(&next_len) = self.free_by_offset.get(&(offset + len)) {
            let next_off = offset + len;
            self.free_by_offset.remove(&next_off);
            self.free_by_size.remove(&(next_len, next_off));
            len += next_len;
        }
        if offset + len == self.bytes.len() {
            self.bytes.truncate(offset);
        } else {
            self.free_by_offset.insert(offset, len);
            self.free_by_size.insert((len, offset));
        }
    }

    pub fn alloc(&mut self, size: usize, align: usize, _zero: bool) -> Result<u64, String> {
        let align = align.max(16);
        if !align.is_power_of_two() || align > 4096 {
            return Err(format!("Unsupported guest heap alignment {align}."));
        }
        let alloc_size = size.max(1);
        let block_len = alloc_size
            .checked_next_multiple_of(16)
            .ok_or("Guest heap size overflow.")?;

        let mut chosen = None;
        for &(free_len, free_off) in self.free_by_size.range((block_len, 0)..).take(16) {
            let Some(aligned) = free_off.checked_next_multiple_of(align) else {
                continue;
            };
            if aligned.saturating_add(block_len) <= free_off + free_len {
                chosen = Some((free_len, free_off, aligned));
                break;
            }
        }
        if let Some((free_len, free_off, aligned)) = chosen {
            self.free_by_size.remove(&(free_len, free_off));
            self.free_by_offset.remove(&free_off);
            let prefix = aligned - free_off;
            if prefix > 0 {
                self.free_by_offset.insert(free_off, prefix);
                self.free_by_size.insert((prefix, free_off));
            }
            let tail_off = aligned + block_len;
            let tail_len = (free_off + free_len) - tail_off;
            if tail_len > 0 {
                self.free_by_offset.insert(tail_off, tail_len);
                self.free_by_size.insert((tail_len, tail_off));
            }
            // Keep deterministic zeroed guest memory rather than exposing stale data.
            self.bytes[aligned..aligned + block_len].fill(0);
            let address = self.base + aligned as u64;
            self.live.insert(address, (alloc_size, block_len));
            return Ok(address);
        }

        let offset = self
            .bytes
            .len()
            .checked_next_multiple_of(align)
            .ok_or("Guest heap alignment overflow.")?;
        let gap_start = self.bytes.len();
        let end = offset
            .checked_add(block_len)
            .filter(|&end| end <= self.limit)
            .ok_or("Guest heap budget exceeded.")?;
        self.bytes.resize(end, 0);
        if offset > gap_start {
            self.insert_free(gap_start, offset - gap_start);
        }
        let address = self.base + offset as u64;
        self.live.insert(address, (alloc_size, block_len));
        Ok(address)
    }

    pub fn realloc(&mut self, address: u64, new_size: usize) -> Result<u64, String> {
        if address == 0 {
            return self.alloc(new_size, 16, false);
        }
        let (old_size, old_block_len) = self
            .live
            .remove(&address)
            .ok_or_else(|| format!("Guest realloc of unknown heap pointer {address:#x}."))?;
        let old_offset = (address - self.base) as usize;
        if new_size == 0 {
            self.insert_free(old_offset, old_block_len);
            return Ok(0);
        }
        let copy_len = old_size.min(new_size);
        let old_data = self.bytes[old_offset..old_offset + copy_len].to_vec();
        let fresh = self.alloc(new_size, 16, false)?;
        let fresh_offset = (fresh - self.base) as usize;
        self.bytes[fresh_offset..fresh_offset + copy_len].copy_from_slice(&old_data);
        self.insert_free(old_offset, old_block_len);
        Ok(fresh)
    }

    pub fn free(&mut self, address: u64) -> Result<(), String> {
        if address == 0 {
            return Ok(());
        }
        let (_, block_len) = self
            .live
            .remove(&address)
            .ok_or_else(|| format!("Guest free of unknown heap pointer {address:#x}."))?;
        let offset = (address - self.base) as usize;
        self.insert_free(offset, block_len);
        Ok(())
    }

    pub fn size(&self, address: u64) -> usize {
        self.live.get(&address).map_or(0, |&(size, _)| size)
    }
}

/// The guest file system as Swift's `Data` file calls see it.
pub struct VfsFiles<'a> {
    pub vfs: &'a mut GuestVfs,
    pub bundle_root: Option<&'a Path>,
}

impl crate::simulator_swift::Files for VfsFiles<'_> {
    fn read(&mut self, path: &str) -> Result<Vec<u8>, i32> {
        self.vfs.read_path(path, self.bundle_root)
    }

    fn write(&mut self, path: &str, bytes: &[u8]) -> Result<(), i32> {
        self.vfs.write_path(path, bytes)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn notification_observers_match_names_and_senders() {
        use super::{NotificationObserver, NotificationTarget, notification_targets};
        let observer = |observer, name: &[u8], object, block| NotificationObserver {
            observer,
            selector: if block == 0 { b"heard:".to_vec() } else { Vec::new() },
            name: name.to_vec(),
            object,
            block,
        };
        let observers = [
            observer(1, b"A", 0, 0),
            observer(2, b"A", 7, 0),
            observer(3, b"", 0, 0),
            observer(4, b"", 8, 0),
            observer(5, b"A", 0, 9),
        ];
        let heard = |name: &[u8], object| -> Vec<NotificationTarget> { notification_targets(&observers, name, object) };
        let selector = |observer| NotificationTarget::Selector { observer, selector: b"heard:".to_vec() };
        assert_eq!(heard(b"A", 0), [selector(1), selector(3), NotificationTarget::Block(9)]);
        assert_eq!(heard(b"A", 7), [selector(1), selector(2), selector(3), NotificationTarget::Block(9)]);
        assert_eq!(heard(b"B", 8), [selector(3), selector(4)]);
        assert!(observers[0].delivers(&selector(1), b"A", 0));
        assert!(!observers[0].delivers(&selector(1), b"B", 0));
        assert!(!observers[1].delivers(&selector(1), b"A", 0));
        assert!(observers[4].delivers(&NotificationTarget::Block(9), b"A", 3));
    }

    #[test]
    fn containers_hand_back_the_app_objects_they_held_last() {
        use super::*;
        let mut foundation = FoundationState::new(0x1000);
        // An app object (not a Foundation object) in an array and a set.
        let guest = 0xdead_0000;
        let array = foundation.alloc(SyntheticObjectKind::Array { items: vec![guest] }, false).unwrap();
        let set = foundation.alloc(SyntheticObjectKind::MutableSet { items: vec![guest] }, false).unwrap();
        assert!(foundation.held_by_container(guest));
        foundation.adopt(guest);
        // Freeing one container leaves the other's reference.
        foundation.release(array);
        assert!(foundation.take_released_guests().is_empty());
        foundation.release(set);
        assert_eq!(foundation.take_released_guests(), [guest]);
        // Removing it from its last container hands it back too.
        let other = 0xbeef_0000;
        let set = foundation.alloc(SyntheticObjectKind::MutableSet { items: vec![other] }, false).unwrap();
        foundation.adopt(other);
        if let Some(SyntheticObjectKind::MutableSet { items }) = foundation.objects.get_mut(&set).map(|o| &mut o.kind) {
            items.clear();
        }
        foundation.disown(other);
        assert_eq!(foundation.take_released_guests(), [other]);
        // An object nobody adopted stays the app's own business.
        let plain = foundation.alloc(SyntheticObjectKind::Array { items: vec![0xf00d_0000] }, false).unwrap();
        foundation.release(plain);
        assert!(foundation.take_released_guests().is_empty());
    }

    #[test]
    fn removing_from_containers_releases_what_only_they_held() {
        use super::*;
        let mut foundation = FoundationState::new(0x1000);
        let guest = 0xdead_0000;
        let kept = 0xbeef_0000;
        // A Foundation object whose last outside reference went while an
        // array held it twice, and an app object a dictionary holds.
        let number = foundation.alloc(SyntheticObjectKind::NumberInt(7), false).unwrap();
        let array = foundation
            .alloc(SyntheticObjectKind::Array { items: vec![number, number, kept] }, false)
            .unwrap();
        foundation.release(number);
        assert!(foundation.objects.contains_key(&number));
        let dictionary = foundation
            .alloc(
                SyntheticObjectKind::MutableDictionary { entries: [(b"k".to_vec(), guest)].into_iter().collect() },
                false,
            )
            .unwrap();
        foundation.adopt(guest);
        let items = |foundation: &mut FoundationState| match foundation.objects.get_mut(&array).map(|o| &mut o.kind) {
            Some(SyntheticObjectKind::Array { items }) => std::mem::take(items),
            _ => unreachable!(),
        };
        // Removing one of two entries keeps it; removing the other frees it.
        let mut all = items(&mut foundation);
        let first = all.remove(0);
        if let Some(SyntheticObjectKind::Array { items }) = foundation.objects.get_mut(&array).map(|o| &mut o.kind) {
            *items = all;
        }
        foundation.disown_all(vec![first]);
        assert!(foundation.objects.contains_key(&number));
        let removed = items(&mut foundation);
        foundation.disown_all(removed);
        assert!(!foundation.objects.contains_key(&number));
        // `kept` still has its own references: it isn't adopted, so nothing
        // hands it back.
        assert!(foundation.take_released_guests().is_empty());
        // Replacing the dictionary's value hands the app object back.
        if let Some(SyntheticObjectKind::MutableDictionary { entries }) =
            foundation.objects.get_mut(&dictionary).map(|o| &mut o.kind)
        {
            entries.insert(b"k".to_vec(), kept);
        }
        foundation.disown_all(vec![guest]);
        assert_eq!(foundation.take_released_guests(), [guest]);
    }

    #[test]
    fn edits_paths_like_nsstring() {
        use super::*;
        for (path, last, parent) in [
            ("/tmp/scratch.tiff", "scratch.tiff", "/tmp"),
            ("/tmp/lock/", "lock", "/tmp"),
            ("/tmp/", "tmp", "/"),
            ("/tmp", "tmp", "/"),
            ("/", "/", "/"),
            ("scratch.tiff", "scratch.tiff", ""),
            ("a/b", "b", "a"),
            ("", "", ""),
        ] {
            assert_eq!(last_path_component(path), last, "{path}");
            assert_eq!(deleting_last_path_component(path), parent, "{path}");
        }
        for (path, extension, without) in [
            ("/tmp/scratch.tiff", "tiff", "/tmp/scratch"),
            (".scratch.tiff", "tiff", ".scratch"),
            ("/tmp/scratch", "", "/tmp/scratch"),
            ("/tmp/", "", "/tmp"),
            ("/scratch..tiff", "tiff", "/scratch."),
            ("scratch.bundle/", "bundle", "scratch"),
            (".tiff", "", ".tiff"),
            ("/", "", "/"),
        ] {
            assert_eq!(path_extension(path), extension, "{path}");
            assert_eq!(deleting_path_extension(path), without, "{path}");
        }
        assert_eq!(appending_path_extension("/tmp/scratch.old", "tiff"), "/tmp/scratch.old.tiff");
        assert_eq!(appending_path_extension("/tmp/", "tiff"), "/tmp.tiff");
    }
    use super::*;

    #[test]
    fn tool_working_directory_resolves_relative_paths() {
        const CREATE: i32 = O_CREAT | O_WRONLY | O_TRUNC;
        let mut vfs = GuestVfs::new();
        // Without a working directory, relative paths look in the bundle.
        assert_eq!(vfs.real_path("out", None), Err(ENOENT));
        vfs.cwd = Some("/home/ycode".to_owned());
        assert_eq!(vfs.mkdir_at(AT_FDCWD, "out", 0o755, None), Ok(()));
        let fd = vfs.open_with(AT_FDCWD, "out/App", CREATE, 0o644, None).unwrap();
        vfs.close_fd(fd);
        assert_eq!(vfs.real_path("out/App", None).unwrap(), "/home/ycode/out/App");
        assert_eq!(vfs.change_dir("out/App"), Err(ENOTDIR));
        assert_eq!(vfs.change_dir("missing"), Err(ENOENT));
        assert_eq!(vfs.change_dir("out"), Ok(()));
        assert_eq!(vfs.cwd.as_deref(), Some("/home/ycode/out"));
        assert_eq!(vfs.real_path("App", None).unwrap(), "/home/ycode/out/App");
        assert_eq!(vfs.change_dir(".."), Ok(()));
        assert_eq!(vfs.cwd.as_deref(), Some("/home/ycode"));
        assert_eq!(vfs.real_path("App", None), Err(ENOENT));
    }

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

    #[test]
    fn guest_heap_coalesces_and_reuses_freed_blocks() {
        let mut heap = GuestHeap::new(0x1000, 128);
        let a = heap.alloc(48, 16, false).unwrap();
        let b = heap.alloc(48, 16, false).unwrap();
        let c = heap.alloc(32, 16, false).unwrap();
        heap.free(a).unwrap();
        heap.free(b).unwrap();
        let merged = heap.alloc(96, 16, false).unwrap();
        assert_eq!(merged, a);
        assert_eq!(heap.size(merged), 96);
        heap.free(merged).unwrap();
        heap.free(c).unwrap();
        assert_eq!(heap.bytes().len(), 0);
    }

    #[test]
    fn virtual_loopback_socket_binds_ephemeral_port_and_registers_with_kqueue() {
        let mut vfs = GuestVfs::new();
        // Datagram sockets stay virtual.
        let sock = vfs.alloc_socket(AF_INET, 2).unwrap();
        let mut sa = [0_u8; 16];
        sa[0] = 16;
        sa[1] = AF_INET as u8;
        sa[4..8].copy_from_slice(&[127, 0, 0, 1]);
        vfs.bind_socket(sock, &sa).unwrap();
        vfs.listen_socket(sock).unwrap();
        let bound = vfs.socket_name(sock).unwrap();
        assert_eq!(bound[0], 16);
        assert_eq!(bound[1], AF_INET as u8);
        let port = u16::from_be_bytes([bound[2], bound[3]]);
        assert!(port >= 49152);
        let queue = vfs.alloc_kqueue();
        let mut change = [0_u8; KEVENT_BYTES];
        change[..8].copy_from_slice(&(sock as u64).to_le_bytes());
        change[8..10].copy_from_slice(&(-1_i16).to_le_bytes());
        change[10..12].copy_from_slice(&0x0021_u16.to_le_bytes()); // EV_ADD | EV_CLEAR
        vfs.update_kqueue(queue, &change).unwrap();
        assert!(vfs.kqueue_read_events(queue).unwrap().next().is_none());
    }

    #[test]
    fn guest_posix_path_helpers_bridge_windows_and_posix_paths() {
        assert_eq!(
            path_to_guest_posix(Path::new(r"\\?\C:\Users\dev\Runner.app")),
            "/C:/Users/dev/Runner.app"
        );
        assert_eq!(
            path_to_guest_posix(Path::new(r"C:\Apps\Runner.app")),
            "/C:/Apps/Runner.app"
        );
        assert_eq!(
            path_to_guest_posix(Path::new("/home/dev/Runner.app")),
            "/home/dev/Runner.app"
        );
        assert_eq!(
            join_guest_posix_path("/C:/Apps/Runner.app", "Frameworks/App.framework"),
            "/C:/Apps/Runner.app/Frameworks/App.framework"
        );
        assert_eq!(
            join_guest_posix_path("/C:/Apps/Runner.app/", r"Frameworks\Flutter.framework"),
            "/C:/Apps/Runner.app/Frameworks/Flutter.framework"
        );
        let root = Path::new("/tmp/Demo.app");
        let resolved =
            resolve_guest_bundle_path(root, root, "/tmp/Demo.app/Frameworks/App.framework");
        assert_eq!(resolved, PathBuf::from("/tmp/Demo.app/Frameworks/App.framework"));
        let fake_win_root = Path::new(r"C:\Apps\Runner.app");
        let resolved_win = resolve_guest_bundle_path(
            fake_win_root,
            fake_win_root,
            "/C:/Apps/Runner.app/Info.plist",
        );
        assert_eq!(resolved_win, fake_win_root.join("Info.plist"));
        // Sibling directory with shared prefix must not map inside root.
        let sibling = resolve_guest_bundle_path(
            fake_win_root,
            fake_win_root,
            "/C:/Apps/Runner.app2/secret",
        );
        assert!(!sibling.starts_with(fake_win_root));
    }

    #[test]
    fn virtual_dev_urandom_and_dev_null_open_without_host_access() {
        let mut vfs = GuestVfs::new();
        let fd_null = vfs.open_with(-2, "/dev/null", 0, 0, None).unwrap();
        assert_eq!(vfs.files.get(&fd_null).unwrap().bytes, b"");
        vfs.close_fd(fd_null);

        let fd_rand = vfs.open_with(-2, "/dev/urandom", 0, 0, None).unwrap();
        let sample = &vfs.files.get(&fd_rand).unwrap().bytes;
        assert!(sample.len() >= 32);
        assert!(sample.iter().any(|&b| b != 0));
        vfs.close_fd(fd_rand);
    }

    const DOCS: &str = "/home/ycode/Documents";
    const CREATE: i32 = O_CREAT | O_WRONLY | O_TRUNC;

    fn stat_size_and_mode(
        vfs: &GuestVfs,
        path: &str,
        root: Option<&Path>,
    ) -> Result<(i64, u16), i32> {
        let mut out = [0_u8; STAT_BYTES];
        vfs.stat_at(-2, path, root, &mut out)?;
        Ok((
            i64::from_le_bytes(out[96..104].try_into().unwrap()),
            u16::from_le_bytes([out[4], out[5]]),
        ))
    }

    fn list_dir(vfs: &mut GuestVfs, path: &str, root: Option<&Path>) -> Vec<(String, u8)> {
        let fd = vfs.open_with(-2, path, O_DIRECTORY, 0, root).unwrap();
        vfs.open_dir_stream(0x1000, fd).unwrap();
        let mut names = Vec::new();
        while let Some(dirent) = vfs.read_dir_stream(0x1000).unwrap() {
            let len = u16::from_le_bytes([dirent[18], dirent[19]]) as usize;
            names.push((
                String::from_utf8(dirent[21..21 + len].to_vec()).unwrap(),
                dirent[20],
            ));
        }
        vfs.close_dir_stream(0x1000).unwrap();
        assert!(!vfs.files.contains_key(&fd));
        names
    }

    #[test]
    fn container_files_round_trip_through_descriptors() {
        let mut vfs = GuestVfs::new();
        // `mkdir -p`: each level is created in turn, and existing levels report EEXIST.
        assert_eq!(
            vfs.mkdir_at(-2, &format!("{DOCS}/a/b"), 0o777, None),
            Err(ENOENT)
        );
        assert_eq!(vfs.mkdir_at(-2, DOCS, 0o777, None), Err(EEXIST));
        vfs.mkdir_at(-2, &format!("{DOCS}/a"), 0o777, None).unwrap();
        vfs.mkdir_at(-2, &format!("{DOCS}/a/b/"), 0o777, None)
            .unwrap();
        let path = format!("{DOCS}/a/b/probe.txt");

        let fd = vfs.open_with(-2, &path, CREATE, 0o666, None).unwrap();
        assert_eq!(vfs.write_fd(fd, b"Read/write OK", None), Ok(13));
        assert_eq!(vfs.read_fd(fd, 4, None), Err(EBADF));
        vfs.close_fd(fd);
        assert_eq!(stat_size_and_mode(&vfs, &path, None), Ok((13, 0o100644)));

        let fd = vfs.open_with(-2, &path, O_RDONLY, 0, None).unwrap();
        assert_eq!(vfs.read_fd(fd, 64, None).unwrap(), b"Read/write OK");
        assert_eq!(vfs.read_fd(fd, 64, None).unwrap(), b"");
        assert_eq!(vfs.seek_fd(fd, -2, 2), Ok(11));
        assert_eq!(vfs.read_fd(fd, 64, None).unwrap(), b"OK");
        assert_eq!(vfs.read_fd(fd, 4, Some(4)).unwrap(), b"/wri");
        assert_eq!(vfs.seek_fd(fd, -1, 0), Err(EINVAL));
        assert_eq!(vfs.write_fd(fd, b"x", None), Err(EBADF));
        assert_eq!(vfs.truncate_fd(fd, 0), Err(EBADF));
        vfs.close_fd(fd);

        let fd = vfs
            .open_with(-2, &path, O_WRONLY | O_APPEND, 0, None)
            .unwrap();
        vfs.write_fd(fd, b"!", None).unwrap();
        assert_eq!(vfs.seek_fd(fd, 0, 0), Ok(0));
        vfs.write_fd(fd, b"?", None).unwrap();
        vfs.close_fd(fd);
        let fd = vfs.open_with(-2, &path, O_RDWR, 0, None).unwrap();
        vfs.write_fd(fd, b"r", Some(0)).unwrap();
        assert_eq!(vfs.read_fd(fd, 64, None).unwrap(), b"read/write OK!?");
        vfs.truncate_fd(fd, 4).unwrap();
        let mut out = [0_u8; STAT_BYTES];
        vfs.fstat_fd(fd, &mut out).unwrap();
        assert_eq!(i64::from_le_bytes(out[96..104].try_into().unwrap()), 4);
        vfs.close_fd(fd);

        // O_TRUNC empties an existing file; a relative openat resolves against a directory fd.
        let dir = vfs
            .open_with(-2, &format!("{DOCS}/a/b"), O_DIRECTORY, 0, None)
            .unwrap();
        let fd = vfs
            .open_with(dir, "probe.txt", CREATE, 0o644, None)
            .unwrap();
        vfs.close_fd(fd);
        assert_eq!(stat_size_and_mode(&vfs, &path, None), Ok((0, 0o100644)));
        let fd = vfs
            .open_with(dir, "../../a/b/./probe.txt", O_RDONLY, 0, None)
            .unwrap();
        vfs.close_fd(fd);
        vfs.close_fd(dir);

        assert_eq!(
            vfs.real_path("/home/ycode/Documents/a/../a/b/", None)
                .unwrap(),
            format!("{DOCS}/a/b")
        );
        let names = list_dir(&mut vfs, &format!("{DOCS}/a/b"), None);
        assert_eq!(
            names,
            [
                (".".into(), DT_DIR),
                ("..".into(), DT_DIR),
                ("probe.txt".into(), DT_REG)
            ]
        );
    }

    #[test]
    fn container_calls_report_darwin_errno() {
        let mut vfs = GuestVfs::new();
        let file = format!("{DOCS}/file");
        let missing = format!("{DOCS}/missing");
        let fd = vfs.open_with(-2, &file, CREATE, 0o644, None).unwrap();
        vfs.close_fd(fd);
        assert_eq!(vfs.open_with(-2, &missing, O_RDONLY, 0, None), Err(ENOENT));
        assert_eq!(
            vfs.open_with(-2, &file, CREATE | O_EXCL, 0o644, None),
            Err(EEXIST)
        );
        assert_eq!(vfs.open_with(-2, DOCS, O_WRONLY, 0, None), Err(EISDIR));
        assert_eq!(vfs.open_with(-2, &file, O_DIRECTORY, 0, None), Err(ENOTDIR));
        assert_eq!(
            vfs.open_with(-2, &format!("{file}/"), O_RDONLY, 0, None),
            Err(ENOTDIR)
        );
        let child = format!("{file}/child");
        assert_eq!(vfs.open_with(-2, &child, CREATE, 0o644, None), Err(ENOTDIR));
        let orphan = format!("{DOCS}/no/child");
        assert_eq!(vfs.open_with(-2, &orphan, CREATE, 0o644, None), Err(ENOENT));
        assert_eq!(vfs.open_with(-2, DOCS, O_ACCMODE, 0, None), Err(EINVAL));
        assert_eq!(stat_size_and_mode(&vfs, &child, None), Err(ENOTDIR));
        assert_eq!(vfs.mkdir_at(-2, &file, 0o755, None), Err(EEXIST));
        assert_eq!(vfs.mkdir_at(-2, "/home", 0o755, None), Err(EEXIST));
        assert_eq!(vfs.unlink_at(-2, DOCS, false, None), Err(EPERM));
        assert_eq!(vfs.unlink_at(-2, &file, true, None), Err(ENOTDIR));
        assert_eq!(vfs.unlink_at(-2, "/home/ycode", true, None), Err(EACCES));
        assert_eq!(vfs.unlink_at(-2, &missing, false, None), Err(ENOENT));
        assert_eq!(vfs.rename_at(-2, &file, -2, DOCS, None), Err(EISDIR));
        assert_eq!(vfs.access_at(-2, &file, W_OK, None), Ok(()));
        assert_eq!(vfs.access_at(-2, "/home", W_OK, None), Err(EACCES));
        assert_eq!(vfs.access_at(-2, &missing, 0, None), Err(ENOENT));
        assert_eq!(vfs.real_path(&missing, None), Err(ENOENT));
        assert_eq!(vfs.read_fd(99, 1, None), Err(EBADF));
        assert_eq!(vfs.open_with(99, "relative", O_RDONLY, 0, None), Err(EBADF));
        let dir = vfs.open_with(-2, DOCS, O_RDONLY, 0, None).unwrap();
        assert_eq!(vfs.read_fd(dir, 1, None), Err(EISDIR));
        assert_eq!(stat_size_and_mode(&vfs, "/", None), Ok((0, 0o040755)));
        assert_eq!(
            list_dir(&mut vfs, "/home", None)[2],
            ("ycode".into(), DT_DIR)
        );
    }

    #[test]
    fn open_descriptors_survive_rename_and_unlink() {
        let mut vfs = GuestVfs::new();
        let path = format!("{DOCS}/probe.txt");
        let renamed = format!("{DOCS}/renamed.txt");
        let fd = vfs
            .open_with(-2, &path, O_CREAT | O_RDWR, 0o644, None)
            .unwrap();
        vfs.write_fd(fd, b"kept", None).unwrap();
        vfs.rename_at(-2, &path, -2, &renamed, None).unwrap();
        assert_eq!(stat_size_and_mode(&vfs, &path, None), Err(ENOENT));
        assert_eq!(stat_size_and_mode(&vfs, &renamed, None), Ok((4, 0o100644)));
        vfs.unlink_at(-2, &renamed, false, None).unwrap();
        assert_eq!(vfs.read_fd(fd, 16, Some(0)).unwrap(), b"kept");
        vfs.close_fd(fd);
        assert_eq!(list_dir(&mut vfs, DOCS, None).len(), 2);

        let template = "/home/ycode/tmp/probe.XXXXXX";
        let temp = vfs.make_temp_dir(template, None).unwrap();
        assert_eq!(temp.len(), template.len());
        assert_eq!(stat_size_and_mode(&vfs, &temp, None), Ok((0, 0o040700)));
        assert_ne!(vfs.make_temp_dir(template, None).unwrap(), temp);
    }

    #[test]
    fn app_bundle_stays_read_only() {
        let bundle = std::env::temp_dir().join(format!("ycode-vfs-bundle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&bundle);
        fs::create_dir_all(bundle.join("Frameworks")).unwrap();
        fs::write(bundle.join("Info.plist"), b"plist").unwrap();
        let canonical = fs::canonicalize(&bundle).unwrap();
        let root = Some(canonical.as_path());
        let info = format!("{}/Info.plist", path_to_guest_posix(&canonical));
        let stolen = format!("{DOCS}/stolen");
        let mine = format!("{DOCS}/mine");
        let mut vfs = GuestVfs::new();

        let fd = vfs.open_with(-2, &info, O_RDONLY, 0, root).unwrap();
        assert_eq!(vfs.read_fd(fd, 16, None).unwrap(), b"plist");
        assert_eq!(vfs.write_fd(fd, b"x", None), Err(EBADF));
        vfs.close_fd(fd);
        assert_eq!(stat_size_and_mode(&vfs, &info, root), Ok((5, 0o100644)));
        assert_eq!(
            stat_size_and_mode(&vfs, "Frameworks", root),
            Ok((0, 0o040755))
        );
        assert_eq!(vfs.open_with(-2, &info, O_WRONLY, 0, root), Err(EACCES));
        assert_eq!(
            vfs.open_with(-2, &info, O_RDWR | O_APPEND, 0, root),
            Err(EACCES)
        );
        assert_eq!(
            vfs.open_with(-2, "Frameworks", O_WRONLY, 0, root),
            Err(EISDIR)
        );
        assert_eq!(
            vfs.open_with(-2, "new.txt", CREATE, 0o644, root),
            Err(EACCES)
        );
        assert_eq!(
            vfs.open_with(-2, "missing/new.txt", CREATE, 0o644, root),
            Err(ENOENT)
        );
        assert_eq!(vfs.mkdir_at(-2, "Frameworks", 0o755, root), Err(EEXIST));
        assert_eq!(vfs.mkdir_at(-2, "Created", 0o755, root), Err(EACCES));
        assert_eq!(vfs.unlink_at(-2, &info, false, root), Err(EACCES));
        assert_eq!(vfs.unlink_at(-2, "Frameworks", true, root), Err(EACCES));
        assert_eq!(vfs.rename_at(-2, &info, -2, &stolen, root), Err(EACCES));
        let fd = vfs.open_with(-2, &mine, CREATE, 0o644, root).unwrap();
        vfs.close_fd(fd);
        assert_eq!(vfs.rename_at(-2, &mine, -2, &info, root), Err(EACCES));
        assert_eq!(vfs.access_at(-2, &info, W_OK, root), Err(EACCES));
        assert_eq!(vfs.access_at(-2, &info, 4, root), Ok(()));
        assert_eq!(vfs.real_path("Info.plist", root), Ok(info.clone()));
        let names = list_dir(&mut vfs, ".", root);
        assert!(names.contains(&("Info.plist".into(), DT_REG)));
        assert!(names.contains(&("Frameworks".into(), DT_DIR)));
        assert_eq!(fs::read(bundle.join("Info.plist")).unwrap(), b"plist");
        assert!(!bundle.join("new.txt").exists() && !bundle.join("Created").exists());
        fs::remove_dir_all(&bundle).unwrap();
    }
}
