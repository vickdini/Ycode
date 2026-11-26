//! The simulated photo library and the photo pickers.
//!
//! Like Xcode's simulator, which ships sample photos and takes images dragged
//! onto its window, each run has a photo library: four sample photos that Ycode
//! draws itself (`Sunrise.jpg`, `Meadow.png`, `Lagoon.jpg`, whose EXIF
//! orientation turns it upright, and `Peaks.png`), or the images in the folder
//! `YCODE_PHOTOS` names, followed by the images added to the app container
//! (the preview adds images dropped on its window). `YCODE_PHOTOS=none` starts
//! with an empty library.
//!
//! The app sees `PHPickerViewController` with `PHPickerConfiguration`,
//! `PHPickerFilter`, `PHPickerResult`, and `NSItemProvider`, and
//! `UIImagePickerController`, whose camera the simulator lacks as Apple's
//! does, with `UIImage`, `UTType`, and `UIAlertController`. A presented picker
//! waits for the simulated user: `YCODE_PICK` answers each picker in turn
//! (`first`, `last`, `all`, `cancel`, or photo names separated by commas, with
//! answers for later pickers after semicolons and the last answer repeating),
//! and without it the preview shows the library over the app's screen. The
//! delegate then gets `picker:didFinishPicking:` or
//! `imagePickerController:didFinishPickingMediaWithInfo:` (or
//! `imagePickerControllerDidCancel:`) on the main run loop. Alerts are answered
//! with their preferred or cancel action in `simulate`, and shown in the
//! preview.
//!
//! The module also runs `NSOperationQueue` work on the main run loop:
//! `NSBlockOperation`s and `NSOperation` subclasses that implement `start` and
//! report `isFinished` through key-value observing, after their dependencies
//! finish. Images go through [`simulator_imageio`].

use crate::{
    simulator_container::{CONTAINER_ROOT, Container},
    simulator_darwin::SyntheticClass,
    simulator_imageio::{self as imageio, Canvas, Decoded, UTI_JPEG, UTI_PNG},
    simulator_services::{Args, Call, Reply, ServiceObject, ServicesGuest},
};
use image::{Rgba, RgbaImage};
use std::{
    collections::{BTreeMap, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// Strings the photo, image, and type frameworks export as data.
pub const PHOTO_STRING_GLOBALS: &[(&str, &[u8])] = &[
    ("_UIImagePickerControllerMediaType", b"UIImagePickerControllerMediaType"),
    ("_UIImagePickerControllerOriginalImage", b"UIImagePickerControllerOriginalImage"),
    ("_UIImagePickerControllerEditedImage", b"UIImagePickerControllerEditedImage"),
    ("_UIImagePickerControllerCropRect", b"UIImagePickerControllerCropRect"),
    ("_UIImagePickerControllerMediaURL", b"UIImagePickerControllerMediaURL"),
    ("_UIImagePickerControllerReferenceURL", b"UIImagePickerControllerReferenceURL"),
    ("_UIImagePickerControllerMediaMetadata", b"UIImagePickerControllerMediaMetadata"),
    ("_UIImagePickerControllerLivePhoto", b"UIImagePickerControllerLivePhoto"),
    ("_UIImagePickerControllerPHAsset", b"UIImagePickerControllerPHAsset"),
    ("_UIImagePickerControllerImageURL", b"UIImagePickerControllerImageURL"),
    ("_kUTTypeImage", b"public.image"),
    ("_kUTTypeMovie", b"public.movie"),
    ("_kUTTypeVideo", b"public.video"),
    ("_kUTTypeJPEG", b"public.jpeg"),
    ("_kUTTypePNG", b"public.png"),
    ("_kUTTypeGIF", b"com.compuserve.gif"),
    ("_kUTTypeTIFF", b"public.tiff"),
    ("_kUTTypeData", b"public.data"),
    ("_kUTTypeItem", b"public.item"),
    ("_kUTTypeLivePhoto", b"com.apple.live-photo"),
    ("_kCGImagePropertyPixelWidth", b"PixelWidth"),
    ("_kCGImagePropertyPixelHeight", b"PixelHeight"),
    ("_kCGImagePropertyOrientation", b"Orientation"),
    ("_kCGImagePropertyDPIWidth", b"DPIWidth"),
    ("_kCGImagePropertyDPIHeight", b"DPIHeight"),
    ("_kCGImagePropertyColorModel", b"ColorModel"),
    ("_kCGImagePropertyColorModelRGB", b"RGB"),
    ("_kCGImagePropertyDepth", b"Depth"),
    ("_kCGImagePropertyHasAlpha", b"HasAlpha"),
    ("_kCGImagePropertyFileSize", b"FileSize"),
    ("_kCGImagePropertyTIFFDictionary", b"{TIFF}"),
    ("_kCGImagePropertyExifDictionary", b"{Exif}"),
    ("_kCGImagePropertyGPSDictionary", b"{GPS}"),
    ("_kCGImagePropertyPNGDictionary", b"{PNG}"),
    ("_kCGImagePropertyJFIFDictionary", b"{JFIF}"),
    ("_kCGImagePropertyGIFDictionary", b"{GIF}"),
    ("_kCGImagePropertyGIFDelayTime", b"DelayTime"),
    ("_kCGImagePropertyGIFUnclampedDelayTime", b"UnclampedDelayTime"),
    ("_kCGImagePropertyGIFLoopCount", b"LoopCount"),
    ("_kCGImagePropertyTIFFOrientation", b"Orientation"),
    ("_kCGImagePropertyExifPixelXDimension", b"PixelXDimension"),
    ("_kCGImagePropertyExifPixelYDimension", b"PixelYDimension"),
    ("_kCGImagePropertyExifDateTimeOriginal", b"DateTimeOriginal"),
    ("_kCGImageSourceShouldCache", b"kCGImageSourceShouldCache"),
    ("_kCGImageSourceTypeIdentifierHint", b"kCGImageSourceTypeIdentifierHint"),
    ("_kCGImageSourceCreateThumbnailFromImageAlways", b"kCGImageSourceCreateThumbnailFromImageAlways"),
    ("_kCGImageSourceCreateThumbnailFromImageIfAbsent", b"kCGImageSourceCreateThumbnailFromImageIfAbsent"),
    ("_kCGImageSourceCreateThumbnailWithTransform", b"kCGImageSourceCreateThumbnailWithTransform"),
    ("_kCGImageSourceThumbnailMaxPixelSize", b"kCGImageSourceThumbnailMaxPixelSize"),
    ("_kCGImageDestinationLossyCompressionQuality", b"kCGImageDestinationLossyCompressionQuality"),
    ("_NSItemProviderErrorDomain", b"NSItemProviderErrorDomain"),
];

/// `UTType` constants, which the app reads as objects.
pub const TYPE_GLOBALS: &[(&str, &str)] = &[
    ("_UTTypeImage", "public.image"),
    ("_UTTypeMovie", "public.movie"),
    ("_UTTypeVideo", "public.video"),
    ("_UTTypeQuickTimeMovie", "com.apple.quicktime-movie"),
    ("_UTTypeMPEG4Movie", "public.mpeg-4"),
    ("_UTTypeJPEG", "public.jpeg"),
    ("_UTTypePNG", "public.png"),
    ("_UTTypeHEIC", "public.heic"),
    ("_UTTypeHEIF", "public.heif"),
    ("_UTTypeGIF", "com.compuserve.gif"),
    ("_UTTypeTIFF", "public.tiff"),
    ("_UTTypeWebP", "org.webmproject.webp"),
    ("_UTTypeRAWImage", "public.camera-raw-image"),
    ("_UTTypeLivePhoto", "com.apple.live-photo"),
    ("_UTTypeData", "public.data"),
    ("_UTTypeItem", "public.item"),
    ("_UTTypeContent", "public.content"),
];

/// The C functions this module implements.
pub const PHOTO_FUNCTIONS: &[&str] = &[
    "_UIImageJPEGRepresentation",
    "_UIImagePNGRepresentation",
    "_CGImageGetWidth",
    "_CGImageGetHeight",
    "_CGImageRetain",
    "_CGImageRelease",
    "_CGImageSourceCreateWithData",
    "_CGImageSourceCreateWithURL",
    "_CGImageSourceGetType",
    "_CGImageSourceGetCount",
    "_CGImageSourceGetStatus",
    "_CGImageSourceCopyProperties",
    "_CGImageSourceCopyPropertiesAtIndex",
    "_CGImageSourceCreateImageAtIndex",
    "_CGImageSourceCreateThumbnailAtIndex",
    "_CGImageDestinationCreateWithData",
    "_CGImageDestinationCreateWithURL",
    "_CGImageDestinationAddImage",
    "_CGImageDestinationAddImageFromSource",
    "_CGImageDestinationSetProperties",
    "_CGImageDestinationFinalize",
    "_CGContextTranslateCTM",
    "_CGContextScaleCTM",
    "_CGContextDrawImage",
    "_CGContextSaveGState",
    "_CGContextRestoreGState",
];

/// Functions that Flutter's own image code also calls on objects of its own,
/// which Ycode stubs elsewhere.
pub const SHARED_FUNCTIONS: &[&str] = &[
    "_CGImageSourceCopyPropertiesAtIndex",
    "_CGImageSourceCreateImageAtIndex",
    "_CGContextTranslateCTM",
    "_CGContextScaleCTM",
    "_CGContextDrawImage",
    "_CGContextSaveGState",
    "_CGContextRestoreGState",
];

/// `UIImagePickerControllerSourceType`.
const SOURCE_PHOTO_LIBRARY: u64 = 0;
const SOURCE_CAMERA: u64 = 1;
/// `UIAlertActionStyle`.
const ACTION_CANCEL: u64 = 1;
/// `NSItemProviderItemUnavailableError`.
const ITEM_UNAVAILABLE: i64 = -1000;

/// Stored pixels shared between objects; prints only its size.
#[derive(Clone)]
pub struct Pixels(pub Arc<RgbaImage>);

impl std::fmt::Debug for Pixels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Pixels({}x{})", self.0.width(), self.0.height())
    }
}

impl PartialEq for Pixels {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Encoded bytes shared between objects; prints only its length.
#[derive(Clone)]
pub struct Bytes(pub Arc<Vec<u8>>);

impl std::fmt::Debug for Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Bytes({})", self.0.len())
    }
}

impl PartialEq for Bytes {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// What a picker shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Filter {
    pub images: bool,
    pub videos: bool,
    pub live_photos: bool,
}

impl Filter {
    fn any() -> Self {
        Self {
            images: true,
            videos: true,
            live_photos: true,
        }
    }
}

/// Which picker a controller is.
#[derive(Clone, Debug, PartialEq)]
pub enum PickerKind {
    /// `PHPickerViewController`.
    PhPicker { limit: u64, filter: Filter },
    /// `UIImagePickerController`.
    ImagePicker {
        source: u64,
        media_types: Vec<Vec<u8>>,
        allows_editing: bool,
    },
}

/// Where a picker is in its life.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum PickerState {
    #[default]
    Idle,
    /// Presented and waiting for the user.
    Presented,
    /// The user answered; the delegate dismisses the picker.
    Answered,
}

/// An image destination's output.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Data(u64),
    Path(String),
}

/// An image added to a destination.
#[derive(Clone, Debug, PartialEq)]
pub enum Pending {
    Image {
        pixels: Pixels,
        properties: Option<plist::Dictionary>,
    },
    Source {
        bytes: Bytes,
        properties: Option<plist::Dictionary>,
    },
}

/// Instances of the photo and image classes.
#[derive(Clone, Debug, PartialEq)]
pub enum PhotoObject {
    /// `PHPhotoLibrary.sharedPhotoLibrary`.
    Library,
    Configuration {
        limit: u64,
        filter: Filter,
    },
    Filter(Filter),
    Picker {
        kind: PickerKind,
        delegate: u64,
        state: PickerState,
        presentation: u64,
    },
    /// A controller's `presentationController`.
    PresentationController {
        controller: u64,
        delegate: u64,
    },
    PickerResult {
        provider: u64,
        identifier: Vec<u8>,
    },
    ItemProvider {
        name: String,
        uti: &'static str,
        bytes: Bytes,
    },
    Type {
        identifier: Vec<u8>,
    },
    /// A `UIImage`: stored pixels, a `UIImageOrientation`, and points per pixel.
    Image {
        pixels: Pixels,
        orientation: u64,
        scale: f64,
        /// The `CGImage` handed out for it.
        cg_image: u64,
    },
    CgImage {
        pixels: Pixels,
    },
    Source {
        bytes: Bytes,
        uti: Option<&'static str>,
    },
    Destination {
        target: Target,
        uti: Vec<u8>,
        images: Vec<Pending>,
        properties: Option<plist::Dictionary>,
    },
    Alert {
        title: Vec<u8>,
        message: Vec<u8>,
        style: u64,
        actions: Vec<u64>,
        preferred: u64,
        state: PickerState,
    },
    AlertAction {
        title: Vec<u8>,
        style: u64,
        handler: u64,
    },
    BlockOperation {
        blocks: Vec<u64>,
    },
    Renderer {
        width: f64,
        height: f64,
        scale: f64,
        opaque: bool,
    },
    RendererFormat {
        scale: f64,
        opaque: bool,
    },
    /// A `UIGraphicsImageRendererContext`, which is also its `CGContext`.
    RendererContext {
        canvas: Box<Canvas>,
        saved: Vec<[f64; 6]>,
        scale: f64,
    },
}

impl PhotoObject {
    pub fn class(&self) -> SyntheticClass {
        match self {
            Self::Library => SyntheticClass::PhPhotoLibrary,
            Self::Configuration { .. } => SyntheticClass::PhPickerConfiguration,
            Self::Filter(_) => SyntheticClass::PhPickerFilter,
            Self::Picker {
                kind: PickerKind::PhPicker { .. },
                ..
            } => SyntheticClass::PhPickerViewController,
            Self::Picker { .. } => SyntheticClass::UiImagePickerController,
            Self::PresentationController { .. } => SyntheticClass::NsObject,
            Self::PickerResult { .. } => SyntheticClass::PhPickerResult,
            Self::ItemProvider { .. } => SyntheticClass::NsItemProvider,
            Self::Type { .. } => SyntheticClass::UtType,
            Self::Image { .. } => SyntheticClass::UiImage,
            Self::CgImage { .. } | Self::Source { .. } | Self::Destination { .. } => {
                SyntheticClass::NsObject
            }
            Self::Alert { .. } => SyntheticClass::UiAlertController,
            Self::AlertAction { .. } => SyntheticClass::UiAlertAction,
            Self::BlockOperation { .. } => SyntheticClass::NsBlockOperation,
            Self::Renderer { .. } => SyntheticClass::UiGraphicsImageRenderer,
            Self::RendererFormat { .. } => SyntheticClass::UiGraphicsImageRendererFormat,
            Self::RendererContext { .. } => SyntheticClass::UiGraphicsImageRendererContext,
        }
    }

    /// Whether the object is a view controller UIKit can present.
    pub fn is_controller(&self) -> bool {
        matches!(self, Self::Picker { .. } | Self::Alert { .. })
    }

    /// The presentation model presented (`true`) or dismissed the controller.
    pub fn set_presented(&mut self, presented: bool) {
        match self {
            Self::Picker { state, .. } | Self::Alert { state, .. } => {
                *state = if presented {
                    PickerState::Presented
                } else {
                    PickerState::Idle
                };
            }
            _ => {}
        }
    }
}

/// The classes this module answers for.
pub fn is_photo_class(class: SyntheticClass) -> bool {
    matches!(
        class,
        SyntheticClass::PhPickerConfiguration
            | SyntheticClass::PhPickerFilter
            | SyntheticClass::PhPickerViewController
            | SyntheticClass::PhPickerResult
            | SyntheticClass::NsItemProvider
            | SyntheticClass::UtType
            | SyntheticClass::UiImage
            | SyntheticClass::UiImagePickerController
            | SyntheticClass::UiAlertController
            | SyntheticClass::UiAlertAction
            | SyntheticClass::NsOperation
            | SyntheticClass::NsBlockOperation
            | SyntheticClass::UiGraphicsImageRenderer
            | SyntheticClass::UiGraphicsImageRendererFormat
            | SyntheticClass::UiGraphicsImageRendererContext
    )
}

/// The argument register that holds a block the call keeps.
pub fn block_argument(selector: &[u8]) -> Option<usize> {
    Some(match selector {
        b"blockOperationWithBlock:" | b"addExecutionBlock:" | b"addOperationWithBlock:" => 2,
        b"loadDataRepresentationForTypeIdentifier:completionHandler:"
        | b"loadFileRepresentationForTypeIdentifier:completionHandler:"
        | b"loadInPlaceFileRepresentationForTypeIdentifier:completionHandler:"
        | b"loadObjectOfClass:completionHandler:" => 3,
        b"loadItemForTypeIdentifier:options:completionHandler:" | b"actionWithTitle:style:handler:" => 4,
        _ => return None,
    })
}

/// The `NSOperationQueue` selectors [`Photos::queue_message`] handles.
pub fn is_queue_selector(selector: &[u8]) -> bool {
    matches!(
        selector,
        b"init"
            | b"addOperation:"
            | b"addOperations:waitUntilFinished:"
            | b"addOperationWithBlock:"
            | b"setName:"
            | b"name"
            | b"setQualityOfService:"
            | b"qualityOfService"
            | b"setMaxConcurrentOperationCount:"
            | b"maxConcurrentOperationCount"
            | b"operationCount"
            | b"setSuspended:"
            | b"isSuspended"
            | b"cancelAllOperations"
            | b"waitUntilAllOperationsAreFinished"
    )
}

/// The `NSOperation` selectors [`Photos::guest_operation_message`] handles for
/// the app's own subclasses.
pub fn is_operation_selector(selector: &[u8]) -> bool {
    matches!(
        selector,
        b"didChangeValueForKey:"
            | b"addDependency:"
            | b"removeDependency:"
            | b"dependencies"
            | b"cancel"
            | b"isCancelled"
            | b"isReady"
    )
}

// ---------------------------------------------------------------------------
// The library.

/// A photo in the library.
#[derive(Clone, Debug, PartialEq)]
pub struct Photo {
    pub name: String,
    pub uti: &'static str,
    pub bytes: Bytes,
    /// The displayed size in pixels.
    pub width: u32,
    pub height: u32,
}

impl Photo {
    fn from_bytes(name: String, bytes: Vec<u8>) -> Result<Self, String> {
        let uti = imageio::sniff(&bytes).ok_or_else(|| format!("{name} is not an image"))?;
        let (width, height) = match imageio::probe(&bytes) {
            Some((width, height, orientation, _)) => imageio::oriented_size(width, height, orientation),
            None => (0, 0),
        };
        Ok(Self {
            name,
            uti,
            bytes: Bytes(Arc::new(bytes)),
            width,
            height,
        })
    }

    fn stem(&self) -> &str {
        self.name.rsplit_once('.').map_or(&self.name, |(stem, _)| stem)
    }
}

/// Where the library's photos come from (`YCODE_PHOTOS`).
#[derive(Clone, Debug, PartialEq)]
pub enum LibrarySource {
    Samples,
    Folder(PathBuf),
    Empty,
}

impl LibrarySource {
    pub fn from_env() -> Self {
        match std::env::var_os("YCODE_PHOTOS") {
            Some(value) if value.is_empty() => Self::Samples,
            Some(value) if value == "none" => Self::Empty,
            Some(value) => Self::Folder(PathBuf::from(value)),
            None => Self::Samples,
        }
    }
}

/// The prefix of added photos among the container's private files.
const ADDED_PREFIX: &str = "photo-";

/// Image file name extensions the library takes.
pub fn is_image_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .and_then(imageio::uti_for_extension)
        .is_some()
}

fn load_library(source: &LibrarySource, container: &Container) -> Result<Vec<Photo>, String> {
    let mut photos = match source {
        LibrarySource::Samples => samples(),
        LibrarySource::Empty => Vec::new(),
        LibrarySource::Folder(dir) => {
            let mut paths: Vec<PathBuf> = if dir.is_file() {
                vec![dir.clone()]
            } else {
                std::fs::read_dir(dir)
                    .map_err(|error| format!("YCODE_PHOTOS: could not read {}: {error}", dir.display()))?
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| path.is_file() && is_image_path(path))
                    .collect()
            };
            paths.sort();
            let mut photos = Vec::new();
            for path in paths {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let bytes = std::fs::read(&path)
                    .map_err(|error| format!("YCODE_PHOTOS: could not read {}: {error}", path.display()))?;
                match Photo::from_bytes(name, bytes) {
                    Ok(photo) => photos.push(photo),
                    Err(error) => eprintln!("Photo library: skipped {}: {error}", path.display()),
                }
            }
            photos
        }
    };
    let mut added = container.private_names();
    added.retain(|name| name.starts_with(ADDED_PREFIX));
    added.sort();
    for file in added {
        if let Some(bytes) = container.read_private(&file)
            && let Ok(photo) = Photo::from_bytes(file[ADDED_PREFIX.len()..].to_owned(), bytes.to_vec())
        {
            photos.push(photo);
        }
    }
    Ok(photos)
}

/// The sample photos: simple scenes Ycode draws itself.
pub fn samples() -> Vec<Photo> {
    let mut photos = Vec::new();
    for (name, pixels, orientation) in sample_pixels() {
        let bytes = if name.ends_with(".png") {
            imageio::encode_png(&pixels)
        } else {
            imageio::encode_jpeg(&pixels, 0.9, orientation)
        };
        if let Ok(bytes) = bytes
            && let Ok(photo) = Photo::from_bytes(name.to_owned(), bytes)
        {
            photos.push(photo);
        }
    }
    photos
}

fn mix(a: [u8; 3], b: [u8; 3], t: f64) -> Rgba<u8> {
    let t = t.clamp(0.0, 1.0);
    let channel = |i: usize| (f64::from(a[i]) + (f64::from(b[i]) - f64::from(a[i])) * t).round() as u8;
    Rgba([channel(0), channel(1), channel(2), 255])
}

/// The sample scenes as stored pixels, with their EXIF orientations.
pub fn sample_pixels() -> Vec<(&'static str, RgbaImage, u8)> {
    // A sun setting over hills.
    let sunrise = RgbaImage::from_fn(1200, 800, |x, y| {
        let (fx, fy) = (f64::from(x), f64::from(y));
        let ground = 560.0 + 24.0 * (fx / 95.0).sin();
        if fy >= ground {
            mix([36, 96, 52], [20, 60, 34], (fy - ground) / 240.0)
        } else if (fx - 600.0).hypot(fy - 500.0) < 150.0 {
            Rgba([255, 214, 72, 255])
        } else {
            mix([44, 62, 140], [250, 142, 62], fy / 560.0)
        }
    });
    // Sky, a cloud, and a green meadow.
    let meadow = RgbaImage::from_fn(800, 600, |x, y| {
        let (fx, fy) = (f64::from(x), f64::from(y));
        let edge = 330.0 + 30.0 * (fx / 120.0).cos();
        if fy >= edge {
            mix([84, 170, 64], [52, 120, 40], (fy - edge) / 270.0)
        } else if ((fx - 230.0) / 110.0).powi(2) + ((fy - 130.0) / 45.0).powi(2) < 1.0 {
            Rgba([250, 250, 252, 255])
        } else {
            Rgba([118, 188, 240, 255])
        }
    });
    // Coral sky, sand, and teal water, upright in a portrait 640 × 960 frame,
    // stored a quarter turn to the left with EXIF orientation 6, as a phone
    // held upright stores its photos.
    let upright = RgbaImage::from_fn(640, 960, |x, y| {
        let (fx, fy) = (f64::from(x), f64::from(y));
        if fy < 320.0 + 16.0 * (fx / 60.0).sin() {
            Rgba([238, 112, 92, 255])
        } else if fy < 640.0 + 16.0 * (fx / 45.0).cos() {
            Rgba([240, 222, 172, 255])
        } else {
            Rgba([28, 148, 160, 255])
        }
    });
    let lagoon = image::imageops::rotate270(&upright);
    // Snowy peaks against a violet sky.
    let peaks = RgbaImage::from_fn(1024, 1024, |x, y| {
        let (fx, fy) = (f64::from(x), f64::from(y));
        let ridge = 380.0 + 0.9 * (fx - 512.0).abs().min(480.0) + 40.0 * (fx / 70.0).sin();
        if fy >= ridge {
            if fy < ridge + 70.0 && fy < 560.0 {
                Rgba([240, 242, 250, 255])
            } else {
                Rgba([62, 52, 96, 255])
            }
        } else {
            mix([70, 44, 140], [196, 150, 220], fy / 1024.0)
        }
    });
    vec![
        ("Sunrise.jpg", sunrise, 1),
        ("Meadow.png", meadow, 1),
        ("Lagoon.jpg", lagoon, 6),
        ("Peaks.png", peaks, 1),
    ]
}

// ---------------------------------------------------------------------------
// The simulated user.

/// How the simulated user answers one picker.
#[derive(Clone, Debug, PartialEq)]
pub enum Answer {
    First,
    Last,
    All,
    Cancel,
    Names(Vec<String>),
}

/// How pickers get answered: by script, or by the preview's user.
#[derive(Clone, Debug, PartialEq)]
pub enum PickPolicy {
    Ask,
    Script(Vec<Answer>),
}

impl PickPolicy {
    /// `YCODE_PICK`; without it the preview asks and `simulate` picks the first
    /// photo.
    pub fn from_env(preview: bool) -> Result<Self, String> {
        match std::env::var("YCODE_PICK") {
            Ok(spec) if !spec.trim().is_empty() => {
                Self::parse(&spec).map_err(|error| format!("YCODE_PICK: {error}"))
            }
            _ if preview => Ok(Self::Ask),
            _ => Ok(Self::Script(vec![Answer::First])),
        }
    }

    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut answers = Vec::new();
        for part in spec.split(';') {
            let part = part.trim();
            answers.push(match part.to_ascii_lowercase().as_str() {
                "" | "first" => Answer::First,
                "last" => Answer::Last,
                "all" => Answer::All,
                "cancel" | "none" => Answer::Cancel,
                _ => Answer::Names(
                    part.split(',')
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                        .collect(),
                ),
            });
        }
        if answers.is_empty() {
            return Err("no answers".into());
        }
        Ok(Self::Script(answers))
    }
}

/// The photos an answer picks, as library indexes, or `None` to cancel.
/// `limit` 0 means no limit.
pub fn resolve(answer: &Answer, library: &[Photo], limit: usize) -> Result<Option<Vec<usize>>, String> {
    let limit = if limit == 0 { usize::MAX } else { limit };
    let picked: Vec<usize> = match answer {
        Answer::Cancel => return Ok(None),
        _ if library.is_empty() => return Ok(None),
        Answer::First => vec![0],
        Answer::Last => vec![library.len() - 1],
        Answer::All => (0..library.len()).collect(),
        Answer::Names(names) => {
            let mut picked = Vec::new();
            for name in names {
                let index = library
                    .iter()
                    .position(|photo| photo.name.eq_ignore_ascii_case(name))
                    .or_else(|| library.iter().position(|photo| photo.stem().eq_ignore_ascii_case(name)))
                    .ok_or_else(|| {
                        format!(
                            "YCODE_PICK names {name}, which isn't in the photo library ({}).",
                            library
                                .iter()
                                .map(|photo| photo.name.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })?;
                picked.push(index);
            }
            picked
        }
    };
    Ok(Some(picked.into_iter().take(limit).collect()))
}

// ---------------------------------------------------------------------------
// What the preview shows.

/// A photo in the preview's picker.
#[derive(Clone, Debug, PartialEq)]
pub struct Thumbnail {
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// A small upright RGBA copy.
    pub size: [usize; 2],
    pub rgba: Arc<Vec<u8>>,
}

/// A sheet the preview draws over the app's screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Sheet {
    /// The photo picker: the library and how many photos the user may pick
    /// (0 for any number).
    Picker {
        serial: u64,
        limit: usize,
        photos: Vec<Thumbnail>,
    },
    /// An alert with its buttons.
    Alert {
        serial: u64,
        title: String,
        message: String,
        actions: Vec<String>,
    },
}

#[cfg(not(test))]
static SHEET: Mutex<Option<Sheet>> = Mutex::new(None);

#[cfg(test)]
thread_local! {
    static SHEET: Mutex<Option<Sheet>> = const { Mutex::new(None) };
}

fn set_sheet(sheet: Option<Sheet>) {
    let apply = |slot: &Mutex<Option<Sheet>>| {
        if let Ok(mut slot) = slot.lock() {
            *slot = sheet;
        }
    };
    #[cfg(not(test))]
    apply(&SHEET);
    #[cfg(test)]
    SHEET.with(apply);
}

/// The sheet the preview should show now.
pub fn sheet() -> Option<Sheet> {
    let read = |slot: &Mutex<Option<Sheet>>| slot.lock().ok().and_then(|slot| slot.clone());
    #[cfg(not(test))]
    return read(&SHEET);
    #[cfg(test)]
    SHEET.with(read)
}

/// Controllers UIKit presented since the services last looked.
#[cfg(not(test))]
static PRESENTED: Mutex<Vec<u64>> = Mutex::new(Vec::new());

#[cfg(test)]
thread_local! {
    static PRESENTED: Mutex<Vec<u64>> = const { Mutex::new(Vec::new()) };
}

fn with_presented<T>(update: impl FnOnce(&mut Vec<u64>) -> T) -> T {
    let apply = |slot: &Mutex<Vec<u64>>| match slot.lock() {
        Ok(mut list) => update(&mut list),
        Err(poisoned) => update(&mut poisoned.into_inner()),
    };
    #[cfg(not(test))]
    return apply(&PRESENTED);
    #[cfg(test)]
    PRESENTED.with(apply)
}

/// The presentation model presented one of this module's controllers.
pub fn note_presented(controller: u64) {
    with_presented(|list| list.push(controller));
}

fn thumbnail(photo: &Photo) -> Thumbnail {
    const SIDE: u32 = 160;
    let (size, rgba) = match imageio::decode(&photo.bytes.0) {
        Ok(decoded) => {
            let upright = imageio::apply_orientation(&decoded.pixels, decoded.orientation);
            let small = image::imageops::thumbnail(&upright, SIDE, SIDE);
            let size = [small.width() as usize, small.height() as usize];
            (size, small.into_raw())
        }
        Err(_) => ([1, 1], vec![128, 128, 128, 255]),
    };
    Thumbnail {
        name: photo.name.clone(),
        width: photo.width,
        height: photo.height,
        size,
        rgba: Arc::new(rgba),
    }
}

/// Answers from the preview.
#[derive(Clone, Debug, PartialEq)]
pub enum PhotoCommand {
    /// The user picked these library photos, or cancelled.
    Pick(Option<Vec<usize>>),
    /// The user tapped an alert button.
    AlertAction(usize),
    /// An image file dropped on the window joins the library.
    Add(PathBuf),
}

// ---------------------------------------------------------------------------
// Operation queues.

#[derive(Clone, Copy, Debug, PartialEq)]
enum OperationState {
    Created,
    Queued,
    Started,
    Finished,
}

#[derive(Clone, Debug)]
struct Operation {
    address: u64,
    dependencies: Vec<u64>,
    state: OperationState,
    cancelled: bool,
}

/// Work a host call finishes once a guest block returns.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Continuation {
    /// `imageWithActions:`: make the image from the renderer context.
    RendererImage { context: u64 },
}

/// The photo library, pickers, alerts, and operation queues.
pub struct Photos {
    source: LibrarySource,
    library: Option<Vec<Photo>>,
    policy: PickPolicy,
    answered: usize,
    controllers: Vec<u64>,
    /// A presented controller waits for the simulated user.
    unanswered: bool,
    shown: Option<u64>,
    serial: u64,
    calls: VecDeque<Call>,
    operations: Vec<Operation>,
    continuations: BTreeMap<u64, Continuation>,
    next_token: u64,
    shared_library: Option<u64>,
    files: u64,
}

impl Photos {
    pub fn new(preview: bool) -> Result<Self, String> {
        set_sheet(None);
        Ok(Self::with(LibrarySource::from_env(), PickPolicy::from_env(preview)?))
    }

    pub fn with(source: LibrarySource, policy: PickPolicy) -> Self {
        Self {
            source,
            library: None,
            policy,
            answered: 0,
            controllers: Vec::new(),
            unanswered: false,
            shown: None,
            serial: 0,
            calls: VecDeque::new(),
            operations: Vec::new(),
            continuations: BTreeMap::new(),
            next_token: 1,
            shared_library: None,
            files: 0,
        }
    }

    fn library(&mut self, container: &Container) -> Result<&[Photo], String> {
        if self.library.is_none() {
            let photos = load_library(&self.source, container)?;
            eprintln!(
                "Photo library: {}",
                if photos.is_empty() {
                    "empty".to_owned()
                } else {
                    photos
                        .iter()
                        .map(|photo| format!("{} ({}×{})", photo.name, photo.width, photo.height))
                        .collect::<Vec<_>>()
                        .join(", ")
                }
            );
            self.library = Some(photos);
        }
        Ok(self.library.as_deref().unwrap_or_default())
    }

    /// Whether the main thread has work.
    pub fn has_work(&self, host_events: bool) -> bool {
        !self.calls.is_empty()
            || self.operations.iter().any(|operation| {
                operation.state == OperationState::Queued
                    && self.dependencies_finished(operation)
            })
            || with_presented(|list| !list.is_empty())
            || (host_events && self.unanswered && !matches!(self.policy, PickPolicy::Ask))
    }

    fn dependencies_finished(&self, operation: &Operation) -> bool {
        operation.dependencies.iter().all(|dependency| {
            self.operations
                .iter()
                .find(|other| other.address == *dependency)
                .is_none_or(|other| other.state == OperationState::Finished)
        })
    }

    /// Whether `controller` waits for the simulated user.
    pub fn waiting(object: Option<&ServiceObject>) -> bool {
        matches!(
            object,
            Some(ServiceObject::Photo(
                PhotoObject::Picker {
                    state: PickerState::Presented,
                    ..
                } | PhotoObject::Alert {
                    state: PickerState::Presented,
                    ..
                }
            ))
        )
    }


    /// The next call for the main thread.
    pub fn next_call(
        &mut self,
        host_events: bool,
        guest: &mut dyn ServicesGuest,
        container: &mut Container,
    ) -> Result<Option<Call>, String> {
        if let Some(call) = self.calls.pop_front() {
            return Ok(Some(call));
        }
        self.run_operations(guest);
        if let Some(call) = self.calls.pop_front() {
            return Ok(Some(call));
        }
        for controller in with_presented(std::mem::take) {
            if !self.controllers.contains(&controller) {
                self.controllers.push(controller);
            }
        }
        self.controllers.retain(|&controller| guest.object(controller).is_some());
        self.unanswered = self
            .controllers
            .iter()
            .any(|&controller| Self::waiting(guest.object(controller)));
        if host_events && self.unanswered {
            let waiting: Vec<u64> = self
                .controllers
                .iter()
                .copied()
                .filter(|&controller| Self::waiting(guest.object(controller)))
                .collect();
            if let Some(&controller) = waiting.first() {
                match &self.policy {
                    PickPolicy::Ask => {
                        if self.shown != Some(controller) {
                            self.show(controller, guest, container)?;
                        }
                    }
                    PickPolicy::Script(answers) => {
                        let is_alert = matches!(
                            guest.object(controller),
                            Some(ServiceObject::Photo(PhotoObject::Alert { .. }))
                        );
                        if is_alert {
                            let index = self.default_action(controller, guest);
                            self.tap_alert(controller, index, guest)?;
                        } else {
                            let answer = answers
                                .get(self.answered)
                                .or(answers.last())
                                .cloned()
                                .unwrap_or(Answer::First);
                            self.answered += 1;
                            let limit = picker_limit(guest.object(controller));
                            let selection = resolve(&answer, self.library(container)?, limit)?;
                            self.finish_picking(controller, selection, guest, container)?;
                        }
                    }
                }
            }
        }
        if self.shown.is_some_and(|shown| !Self::waiting(guest.object(shown))) {
            self.shown = None;
            set_sheet(None);
        }
        self.unanswered = self
            .controllers
            .iter()
            .any(|&controller| Self::waiting(guest.object(controller)));
        Ok(self.calls.pop_front())
    }

    /// Shows a waiting picker or alert in the preview.
    fn show(
        &mut self,
        controller: u64,
        guest: &mut dyn ServicesGuest,
        container: &mut Container,
    ) -> Result<(), String> {
        self.serial += 1;
        let serial = self.serial;
        let sheet = match guest.object(controller).cloned() {
            Some(ServiceObject::Photo(PhotoObject::Alert {
                title,
                message,
                actions,
                ..
            })) => Sheet::Alert {
                serial,
                title: String::from_utf8_lossy(&title).into_owned(),
                message: String::from_utf8_lossy(&message).into_owned(),
                actions: actions
                    .iter()
                    .map(|&action| match guest.object(action) {
                        Some(ServiceObject::Photo(PhotoObject::AlertAction { title, .. })) => {
                            String::from_utf8_lossy(title).into_owned()
                        }
                        _ => String::new(),
                    })
                    .collect(),
            },
            object => {
                let limit = picker_limit(object.as_ref());
                let photos = self.library(container)?.iter().map(thumbnail).collect();
                Sheet::Picker {
                    serial,
                    limit,
                    photos,
                }
            }
        };
        self.shown = Some(controller);
        set_sheet(Some(sheet));
        Ok(())
    }

    /// Applies a preview command.
    pub fn command(
        &mut self,
        command: PhotoCommand,
        guest: &mut dyn ServicesGuest,
        container: &mut Container,
    ) -> Result<(), String> {
        match command {
            PhotoCommand::Pick(selection) => {
                if let Some(controller) = self.shown.take() {
                    set_sheet(None);
                    if Self::waiting(guest.object(controller)) {
                        self.finish_picking(controller, selection, guest, container)?;
                    }
                }
            }
            PhotoCommand::AlertAction(index) => {
                if let Some(controller) = self.shown.take() {
                    set_sheet(None);
                    if Self::waiting(guest.object(controller)) {
                        self.tap_alert(controller, index, guest)?;
                    }
                }
            }
            PhotoCommand::Add(path) => self.add(&path, container)?,
        }
        Ok(())
    }

    /// Adds an image file to the library, kept in the app container.
    pub fn add(&mut self, path: &Path, container: &mut Container) -> Result<(), String> {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().replace([':', '\\'], "_"))
            .unwrap_or_else(|| "Photo.jpg".into());
        let bytes = std::fs::read(path).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
        let photo = match Photo::from_bytes(name.clone(), bytes) {
            Ok(photo) => photo,
            Err(error) => {
                eprintln!("Photo library: didn't add {}: {error}", path.display());
                return Ok(());
            }
        };
        container.write_private(&format!("{ADDED_PREFIX}{name}"), &photo.bytes.0)?;
        eprintln!("Photo library: added {} ({}×{})", photo.name, photo.width, photo.height);
        if let Some(library) = &mut self.library {
            library.retain(|existing| existing.name != photo.name);
            library.push(photo);
        }
        Ok(())
    }

    /// The alert action the simulated user taps: the preferred action, else the
    /// cancel action, else the first.
    fn default_action(&self, alert: u64, guest: &dyn ServicesGuest) -> usize {
        let Some(ServiceObject::Photo(PhotoObject::Alert {
            actions, preferred, ..
        })) = guest.object(alert)
        else {
            return 0;
        };
        actions
            .iter()
            .position(|action| action == preferred)
            .or_else(|| {
                actions.iter().position(|&action| {
                    matches!(
                        guest.object(action),
                        Some(ServiceObject::Photo(PhotoObject::AlertAction { style: ACTION_CANCEL, .. }))
                    )
                })
            })
            .unwrap_or(0)
    }

    /// The user taps an alert button: UIKit dismisses the alert, then calls
    /// the action's handler.
    fn tap_alert(&mut self, alert: u64, index: usize, guest: &mut dyn ServicesGuest) -> Result<(), String> {
        let Some(ServiceObject::Photo(PhotoObject::Alert {
            title,
            message,
            actions,
            state,
            ..
        })) = guest.object_mut(alert)
        else {
            return Ok(());
        };
        *state = PickerState::Answered;
        let (title, message, actions) = (title.clone(), message.clone(), actions.clone());
        let action = actions.get(index).copied().unwrap_or(0);
        let (label, handler) = match guest.object(action) {
            Some(ServiceObject::Photo(PhotoObject::AlertAction { title, handler, .. })) => {
                (String::from_utf8_lossy(title).into_owned(), *handler)
            }
            _ => (String::new(), 0),
        };
        eprintln!(
            "Alert: “{}” {} answered {}",
            String::from_utf8_lossy(&title),
            String::from_utf8_lossy(&message),
            if label.is_empty() { "(no buttons)" } else { &label }
        );
        self.calls.push_back(Call::Dismiss { controller: alert });
        if handler != 0 {
            self.calls.push_back(Call::Block {
                block: handler,
                args: [action, 0, 0],
            });
        }
        Ok(())
    }

    /// The user finishes with a picker: picks `selection` or cancels.
    fn finish_picking(
        &mut self,
        picker: u64,
        selection: Option<Vec<usize>>,
        guest: &mut dyn ServicesGuest,
        container: &mut Container,
    ) -> Result<(), String> {
        let Some(ServiceObject::Photo(PhotoObject::Picker {
            kind,
            delegate,
            state,
            ..
        })) = guest.object_mut(picker)
        else {
            return Ok(());
        };
        *state = PickerState::Answered;
        let (kind, delegate) = (kind.clone(), *delegate);
        let photos: Vec<Photo> = match &selection {
            Some(indexes) => {
                let library = self.library(container)?;
                indexes.iter().filter_map(|&index| library.get(index).cloned()).collect()
            }
            None => Vec::new(),
        };
        eprintln!(
            "Photo picker: {}",
            if selection.is_none() {
                "cancelled".to_owned()
            } else if photos.is_empty() {
                "the library is empty; cancelled".to_owned()
            } else {
                format!(
                    "picked {}",
                    photos.iter().map(|photo| photo.name.as_str()).collect::<Vec<_>>().join(", ")
                )
            }
        );
        if delegate == 0 {
            return Ok(());
        }
        match kind {
            PickerKind::PhPicker { .. } => {
                let mut results = Vec::new();
                for photo in &photos {
                    let provider = guest.alloc(ServiceObject::Photo(PhotoObject::ItemProvider {
                        name: photo.stem().to_owned(),
                        uti: photo.uti,
                        bytes: photo.bytes.clone(),
                    }))?;
                    let identifier = format!("{}/L0/001", photo_identifier(&photo.name)).into_bytes();
                    results.push(guest.alloc(ServiceObject::Photo(PhotoObject::PickerResult {
                        provider,
                        identifier,
                    }))?);
                }
                let results = guest.array(results)?;
                self.calls.push_back(Call::Message {
                    receiver: delegate,
                    candidates: vec![(b"picker:didFinishPicking:", vec![picker, results])],
                    on_missing: Some("The photo picker's delegate doesn't implement picker:didFinishPicking:.".into()),
                });
            }
            PickerKind::ImagePicker { allows_editing, .. } => {
                let Some(photo) = photos.first() else {
                    self.calls.push_back(Call::Message {
                        receiver: delegate,
                        candidates: vec![(b"imagePickerControllerDidCancel:", vec![picker])],
                        on_missing: None,
                    });
                    return Ok(());
                };
                let decoded = imageio::decode(&photo.bytes.0)
                    .map_err(|error| format!("Could not decode {}: {error}", photo.name))?;
                let image = new_image(guest, &decoded, 1.0)?;
                // The picker exports the photo to a file in the app's tmp folder.
                let extension = imageio::extension_and_mime(photo.uti).map_or("jpeg", |(extension, _)| extension);
                let path = self.temporary_file(extension, &photo.bytes.0, container)?;
                let url = guest.url(format!("file://{path}").as_bytes())?;
                let media_type = guest.string(b"public.image")?;
                let mut entries = vec![
                    (b"UIImagePickerControllerMediaType".to_vec(), media_type),
                    (b"UIImagePickerControllerOriginalImage".to_vec(), image),
                    (b"UIImagePickerControllerImageURL".to_vec(), url),
                ];
                if allows_editing {
                    entries.push((b"UIImagePickerControllerEditedImage".to_vec(), image));
                }
                let info = guest.dictionary(entries)?;
                self.calls.push_back(Call::Message {
                    receiver: delegate,
                    candidates: vec![(b"imagePickerController:didFinishPickingMediaWithInfo:", vec![picker, info])],
                    on_missing: Some(
                        "The image picker's delegate doesn't implement imagePickerController:didFinishPickingMediaWithInfo:."
                            .into(),
                    ),
                });
            }
        }
        Ok(())
    }

    fn temporary_file(&mut self, extension: &str, bytes: &[u8], container: &mut Container) -> Result<String, String> {
        self.files += 1;
        let path = format!(
            "{CONTAINER_ROOT}/tmp/{:08X}-YCODE-PHOTO-{:04}.{extension}",
            0x5EED_0000_u32 + self.files as u32,
            self.files
        );
        container
            .write_file(&path, bytes)
            .map_err(|error| format!("Could not write {path}: error {error}"))?;
        Ok(path)
    }

    // -----------------------------------------------------------------------
    // Operation queues.

    fn operation(&mut self, address: u64) -> &mut Operation {
        if let Some(index) = self.operations.iter().position(|operation| operation.address == address) {
            return &mut self.operations[index];
        }
        self.operations.push(Operation {
            address,
            dependencies: Vec::new(),
            state: OperationState::Created,
            cancelled: false,
        });
        self.operations.last_mut().unwrap()
    }

    /// Whether the queues know `address` as an operation.
    pub fn is_operation(&self, address: u64) -> bool {
        self.operations.iter().any(|operation| operation.address == address)
    }

    fn enqueue(&mut self, operation: u64) {
        let entry = self.operation(operation);
        if entry.state == OperationState::Created {
            entry.state = OperationState::Queued;
        }
    }

    /// Starts the queued operations whose dependencies have finished.
    fn run_operations(&mut self, guest: &mut dyn ServicesGuest) {
        while let Some(index) = self.operations.iter().position(|operation| {
            operation.state == OperationState::Queued && self.dependencies_finished(operation)
        }) {
            let address = self.operations[index].address;
            let cancelled = self.operations[index].cancelled;
            match guest.object(address) {
                Some(ServiceObject::Photo(PhotoObject::BlockOperation { blocks })) => {
                    if !cancelled {
                        for &block in blocks {
                            self.calls.push_back(Call::Block { block, args: [0; 3] });
                        }
                    }
                    self.operations[index].state = OperationState::Finished;
                }
                _ => {
                    // The app's own NSOperation subclass: it reports isFinished
                    // through key-value observing.
                    self.operations[index].state = OperationState::Started;
                    self.calls.push_back(Call::Message {
                        receiver: address,
                        candidates: vec![(b"start", Vec::new())],
                        on_missing: Some(
                            "Ycode runs NSOperation subclasses that implement start and report isFinished; this one doesn't implement start."
                                .into(),
                        ),
                    });
                }
            }
        }
    }

    /// An `NSOperationQueue` instance message.
    pub fn queue_message(
        &mut self,
        selector: &[u8],
        args: &Args,
        guest: &mut dyn ServicesGuest,
    ) -> Result<Option<Reply>, String> {
        let x = &args.x;
        let value = match selector {
            b"init" => x[0],
            b"addOperation:" => {
                self.enqueue(x[2]);
                0
            }
            b"addOperations:waitUntilFinished:" => {
                if x[3] & 0xff != 0 {
                    return Err("NSOperationQueue addOperations:waitUntilFinished:YES is unsupported.".into());
                }
                for operation in guest.array_items(x[2]).unwrap_or_default() {
                    self.enqueue(operation);
                }
                0
            }
            b"addOperationWithBlock:" => {
                let operation = guest.alloc(ServiceObject::Photo(PhotoObject::BlockOperation { blocks: vec![x[2]] }))?;
                self.enqueue(operation);
                0
            }
            b"name" => 0,
            b"qualityOfService" => 0x19,
            b"maxConcurrentOperationCount" => u64::MAX,
            b"operationCount" => self
                .operations
                .iter()
                .filter(|operation| matches!(operation.state, OperationState::Queued | OperationState::Started))
                .count() as u64,
            b"isSuspended" => 0,
            b"setName:" | b"setQualityOfService:" | b"setMaxConcurrentOperationCount:" => 0,
            b"setSuspended:" => {
                if x[2] & 0xff != 0 {
                    return Err("Suspending an NSOperationQueue is unsupported.".into());
                }
                0
            }
            b"cancelAllOperations" => {
                for operation in &mut self.operations {
                    operation.cancelled = true;
                }
                0
            }
            b"waitUntilAllOperationsAreFinished" => {
                if self
                    .operations
                    .iter()
                    .any(|operation| operation.state != OperationState::Finished)
                {
                    return Err("NSOperationQueue waitUntilAllOperationsAreFinished with unfinished operations would block the main thread.".into());
                }
                0
            }
            _ => return Ok(None),
        };
        Ok(Some(Reply::Value(value)))
    }

    /// An `NSOperation` message to an instance of the app's own subclass that
    /// the subclass doesn't implement. `key` is the string argument of
    /// `didChangeValueForKey:`.
    pub fn guest_operation_message(&mut self, receiver: u64, selector: &[u8], argument: u64, key: Option<&[u8]>) -> u64 {
        match selector {
            b"didChangeValueForKey:" => {
                if key == Some(b"isFinished") && self.is_operation(receiver) {
                    self.operation(receiver).state = OperationState::Finished;
                }
                0
            }
            b"addDependency:" => {
                let entry = self.operation(receiver);
                if !entry.dependencies.contains(&argument) {
                    entry.dependencies.push(argument);
                }
                0
            }
            b"removeDependency:" => {
                self.operation(receiver).dependencies.retain(|&dependency| dependency != argument);
                0
            }
            b"cancel" => {
                self.operation(receiver).cancelled = true;
                0
            }
            b"isCancelled" => u64::from(
                self.operations
                    .iter()
                    .any(|operation| operation.address == receiver && operation.cancelled),
            ),
            b"isReady" => {
                let ready = self
                    .operations
                    .iter()
                    .find(|operation| operation.address == receiver)
                    .is_none_or(|operation| self.dependencies_finished(operation));
                u64::from(ready)
            }
            _ => 0,
        }
    }

    // -----------------------------------------------------------------------
    // Messages.

    /// A class message to one of this module's classes, or `PHPhotoLibrary`'s
    /// `sharedPhotoLibrary`.
    pub fn class_message(
        &mut self,
        class: SyntheticClass,
        selector: &[u8],
        args: &Args,
        guest: &mut dyn ServicesGuest,
        container: &mut Container,
    ) -> Result<Option<Reply>, String> {
        let x = &args.x;
        let photo = |object: PhotoObject| ServiceObject::Photo(object);
        let value = match (class, selector) {
            (SyntheticClass::PhPhotoLibrary, b"sharedPhotoLibrary") => match self.shared_library {
                Some(library) => library,
                None => {
                    let library = guest.alloc(photo(PhotoObject::Library))?;
                    self.shared_library = Some(library);
                    library
                }
            },
            (SyntheticClass::PhPhotoLibrary, _) => return Ok(None),
            (_, b"class" | b"self") => x[0],
            (_, b"alloc" | b"allocWithZone:" | b"new") => {
                let Some(object) = new_instance(class) else {
                    return Err(format!("Allocating {class:?} directly is unsupported."));
                };
                let counted = matches!(object, PhotoObject::Image { .. });
                if counted {
                    guest.alloc_counted(photo(object))?
                } else {
                    guest.alloc(photo(object))?
                }
            }
            (SyntheticClass::PhPickerFilter, b"imagesFilter") => guest.alloc(photo(PhotoObject::Filter(Filter {
                images: true,
                ..Filter::default()
            })))?,
            (SyntheticClass::PhPickerFilter, b"videosFilter") => guest.alloc(photo(PhotoObject::Filter(Filter {
                videos: true,
                ..Filter::default()
            })))?,
            (SyntheticClass::PhPickerFilter, b"livePhotosFilter") => guest.alloc(photo(PhotoObject::Filter(Filter {
                live_photos: true,
                ..Filter::default()
            })))?,
            (SyntheticClass::PhPickerFilter, b"anyFilterMatchingSubfilters:" | b"allFilterMatchingSubfilters:") => {
                let mut filter = Filter::default();
                let all = selector.starts_with(b"all");
                let subfilters: Vec<Filter> = guest
                    .array_items(x[2])
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|item| match guest.object(item) {
                        Some(ServiceObject::Photo(PhotoObject::Filter(filter))) => Some(*filter),
                        _ => None,
                    })
                    .collect();
                if all {
                    filter = Filter::any();
                    for sub in &subfilters {
                        filter.images &= sub.images;
                        filter.videos &= sub.videos;
                        filter.live_photos &= sub.live_photos;
                    }
                } else {
                    for sub in &subfilters {
                        filter.images |= sub.images;
                        filter.videos |= sub.videos;
                        filter.live_photos |= sub.live_photos;
                    }
                }
                guest.alloc(photo(PhotoObject::Filter(filter)))?
            }
            (SyntheticClass::PhPickerFilter, b"notFilterOfSubfilter:") => {
                let inner = match guest.object(x[2]) {
                    Some(ServiceObject::Photo(PhotoObject::Filter(filter))) => *filter,
                    _ => Filter::default(),
                };
                guest.alloc(photo(PhotoObject::Filter(Filter {
                    images: !inner.images,
                    videos: !inner.videos,
                    live_photos: !inner.live_photos,
                })))?
            }
            (SyntheticClass::PhPickerFilter, _) if selector.ends_with(b"Filter") => {
                // Screenshots, panoramas, and the other image subtypes.
                guest.alloc(photo(PhotoObject::Filter(Filter {
                    images: true,
                    ..Filter::default()
                })))?
            }
            (SyntheticClass::UiImagePickerController, b"isSourceTypeAvailable:") => {
                // Like Apple's simulator, Ycode has no camera.
                u64::from(x[2] != SOURCE_CAMERA)
            }
            (
                SyntheticClass::UiImagePickerController,
                b"isCameraDeviceAvailable:" | b"isFlashAvailableForCameraDevice:",
            ) => 0,
            (SyntheticClass::UiImagePickerController, b"availableMediaTypesForSourceType:") => {
                if x[2] == SOURCE_CAMERA {
                    0
                } else {
                    let image = guest.string(b"public.image")?;
                    let movie = guest.string(b"public.movie")?;
                    guest.array(vec![image, movie])?
                }
            }
            (SyntheticClass::UiImagePickerController, b"availableCaptureModesForCameraDevice:") => 0,
            (SyntheticClass::UiImage, b"imageWithData:" | b"imageWithData:scale:") => {
                let scale = if selector == b"imageWithData:scale:" { args.d[0] } else { 1.0 };
                match guest.data_bytes(x[2]).and_then(|bytes| imageio::decode(&bytes).ok()) {
                    Some(decoded) => new_image(guest, &decoded, scale)?,
                    None => 0,
                }
            }
            (SyntheticClass::UiImage, b"imageWithContentsOfFile:") => {
                let path = guest.string_bytes(x[2]).unwrap_or_default();
                let path = String::from_utf8_lossy(&path).into_owned();
                match container.read_file(&path).and_then(|bytes| imageio::decode(bytes).ok()) {
                    Some(decoded) => new_image(guest, &decoded, 1.0)?,
                    None => 0,
                }
            }
            (SyntheticClass::UiImage, b"imageWithCGImage:" | b"imageWithCGImage:scale:orientation:") => {
                let (scale, orientation) = if selector == b"imageWithCGImage:" {
                    (1.0, 0)
                } else {
                    (args.d[0], x[3])
                };
                match guest.object(x[2]) {
                    Some(ServiceObject::Photo(PhotoObject::CgImage { pixels })) => {
                        let pixels = pixels.clone();
                        guest.alloc_counted(photo(PhotoObject::Image {
                            pixels,
                            orientation,
                            scale: positive(scale),
                            cg_image: 0,
                        }))?
                    }
                    _ => 0,
                }
            }
            (SyntheticClass::UiImage, _) if selector.starts_with(b"imageNamed:") || selector.starts_with(b"systemImageNamed:") => {
                // Ycode doesn't read asset catalogs.
                0
            }
            (SyntheticClass::UtType, b"typeWithIdentifier:") => {
                let identifier = guest.string_bytes(x[2]).unwrap_or_default();
                guest.alloc(photo(PhotoObject::Type { identifier }))?
            }
            (SyntheticClass::UtType, b"typeWithFilenameExtension:" | b"typeWithFilenameExtension:conformingToType:") => {
                let extension = guest.string_bytes(x[2]).unwrap_or_default();
                match imageio::uti_for_extension(&String::from_utf8_lossy(&extension)) {
                    Some(uti) => guest.alloc(photo(PhotoObject::Type {
                        identifier: uti.as_bytes().to_vec(),
                    }))?,
                    None => 0,
                }
            }
            (SyntheticClass::UtType, b"typeWithMIMEType:") => {
                let mime = guest.string_bytes(x[2]).unwrap_or_default();
                let uti = [UTI_JPEG, UTI_PNG, imageio::UTI_HEIC, imageio::UTI_GIF, imageio::UTI_TIFF]
                    .into_iter()
                    .find(|uti| imageio::extension_and_mime(uti).is_some_and(|(_, m)| m.as_bytes() == mime));
                match uti {
                    Some(uti) => guest.alloc(photo(PhotoObject::Type {
                        identifier: uti.as_bytes().to_vec(),
                    }))?,
                    None => 0,
                }
            }
            (SyntheticClass::NsBlockOperation, b"blockOperationWithBlock:") => {
                guest.alloc(photo(PhotoObject::BlockOperation { blocks: vec![x[2]] }))?
            }
            (
                SyntheticClass::UiGraphicsImageRendererFormat,
                b"defaultFormat" | b"preferredFormat" | b"formatForTraitCollection:",
            ) => guest.alloc(photo(PhotoObject::RendererFormat {
                scale: 1.0,
                opaque: false,
            }))?,
            (SyntheticClass::UiAlertController, b"alertControllerWithTitle:message:preferredStyle:") => {
                let title = guest.string_bytes(x[2]).unwrap_or_default();
                let message = guest.string_bytes(x[3]).unwrap_or_default();
                guest.alloc(photo(PhotoObject::Alert {
                    title,
                    message,
                    style: x[4],
                    actions: Vec::new(),
                    preferred: 0,
                    state: PickerState::Idle,
                }))?
            }
            (SyntheticClass::UiAlertAction, b"actionWithTitle:style:handler:") => {
                let title = guest.string_bytes(x[2]).unwrap_or_default();
                guest.alloc(photo(PhotoObject::AlertAction {
                    title,
                    style: x[3],
                    handler: x[4],
                }))?
            }
            _ => return Ok(None),
        };
        Ok(Some(Reply::Value(value)))
    }

    /// An instance message to one of this module's objects.
    pub fn instance_message(
        &mut self,
        receiver: u64,
        selector: &[u8],
        args: &Args,
        guest: &mut dyn ServicesGuest,
        container: &mut Container,
    ) -> Result<Option<Reply>, String> {
        let x = &args.x;
        let Some(ServiceObject::Photo(object)) = guest.object(receiver) else {
            return Ok(None);
        };
        let object = shallow(object);
        let photo = |object: PhotoObject| ServiceObject::Photo(object);
        macro_rules! update {
            ($pattern:pat => $body:expr) => {{
                if let Some(ServiceObject::Photo($pattern)) = guest.object_mut(receiver) {
                    $body;
                }
                0
            }};
        }
        let string = |guest: &mut dyn ServicesGuest, bytes: &[u8]| guest.string(bytes);
        let value = match (&object, selector) {
            (_, b"init" | b"self" | b"retain" | b"autorelease" | b"copy" | b"copyWithZone:") => receiver,
            (_, b"hash") => receiver,
            (_, b"isEqual:") => match (&object, guest.object(x[2])) {
                (PhotoObject::Type { identifier }, Some(ServiceObject::Photo(PhotoObject::Type { identifier: other }))) => {
                    u64::from(identifier == other)
                }
                _ => u64::from(receiver == x[2]),
            },
            (_, b"respondsToSelector:") => {
                let name = guest.selector_name(x[2]).unwrap_or_default();
                u64::from(responds(&object, &name))
            }
            (_, b"isKindOfClass:" | b"isMemberOfClass:") => {
                u64::from(guest.class_address(object.class()) == x[2])
            }
            // Configurations.
            (PhotoObject::Configuration { .. }, b"initWithPhotoLibrary:") => receiver,
            (PhotoObject::Configuration { limit, .. }, b"selectionLimit") => *limit,
            (PhotoObject::Configuration { .. }, b"setSelectionLimit:") => {
                update!(PhotoObject::Configuration { limit, .. } => *limit = x[2])
            }
            (PhotoObject::Configuration { .. }, b"setFilter:") => {
                let new = match guest.object(x[2]) {
                    Some(ServiceObject::Photo(PhotoObject::Filter(filter))) => *filter,
                    _ => Filter::any(),
                };
                update!(PhotoObject::Configuration { filter, .. } => *filter = new)
            }
            (PhotoObject::Configuration { filter, .. }, b"filter") => guest.alloc(photo(PhotoObject::Filter(*filter)))?,
            (
                PhotoObject::Configuration { .. },
                b"setPreferredAssetRepresentationMode:" | b"setSelection:" | b"setPreselectedAssetIdentifiers:"
                | b"setMode:" | b"setDisabledCapabilities:" | b"setEdgesWithoutContentMargins:",
            ) => 0,
            (PhotoObject::Configuration { .. }, b"preferredAssetRepresentationMode" | b"selection" | b"mode") => 0,
            // Pickers.
            (PhotoObject::Picker { .. }, b"initWithConfiguration:") => {
                let (new_limit, new_filter) = match guest.object(x[2]) {
                    Some(ServiceObject::Photo(PhotoObject::Configuration { limit, filter })) => (*limit, *filter),
                    _ => (1, Filter::any()),
                };
                update!(PhotoObject::Picker { kind, .. } => *kind = PickerKind::PhPicker { limit: new_limit, filter: new_filter });
                receiver
            }
            (PhotoObject::Picker { .. }, b"initWithNibName:bundle:") => receiver,
            (PhotoObject::Picker { delegate, .. }, b"delegate") => *delegate,
            (PhotoObject::Picker { .. }, b"setDelegate:") => {
                update!(PhotoObject::Picker { delegate, .. } => *delegate = x[2])
            }
            (PhotoObject::Picker { kind: PickerKind::PhPicker { limit, filter }, .. }, b"configuration") => {
                guest.alloc(photo(PhotoObject::Configuration { limit: *limit, filter: *filter }))?
            }
            (PhotoObject::Picker { kind: PickerKind::ImagePicker { source, .. }, .. }, b"sourceType") => *source,
            (PhotoObject::Picker { .. }, b"setSourceType:") => {
                if x[2] == SOURCE_CAMERA {
                    return Err("Guest raised NSInvalidArgumentException: Source type 1 not available".into());
                }
                update!(PhotoObject::Picker { kind: PickerKind::ImagePicker { source, .. }, .. } => *source = x[2])
            }
            (PhotoObject::Picker { kind: PickerKind::ImagePicker { media_types, .. }, .. }, b"mediaTypes") => {
                let items = media_types
                    .clone()
                    .iter()
                    .map(|uti| guest.string(uti))
                    .collect::<Result<Vec<_>, _>>()?;
                guest.array(items)?
            }
            (PhotoObject::Picker { .. }, b"setMediaTypes:") => {
                let items: Vec<Vec<u8>> = guest
                    .array_items(x[2])
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|item| guest.string_bytes(item))
                    .collect();
                update!(PhotoObject::Picker { kind: PickerKind::ImagePicker { media_types, .. }, .. } => *media_types = items)
            }
            (PhotoObject::Picker { kind: PickerKind::ImagePicker { allows_editing, .. }, .. }, b"allowsEditing") => {
                u64::from(*allows_editing)
            }
            (PhotoObject::Picker { .. }, b"setAllowsEditing:") => {
                update!(PhotoObject::Picker { kind: PickerKind::ImagePicker { allows_editing, .. }, .. } => *allows_editing = x[2] & 0xff != 0)
            }
            (PhotoObject::Picker { .. }, b"setCameraDevice:" | b"setCameraCaptureMode:" | b"setCameraFlashMode:") => {
                return Err("Guest raised NSInvalidArgumentException: the camera is not available".into());
            }
            (
                PhotoObject::Picker { .. } | PhotoObject::Alert { .. },
                b"setModalPresentationStyle:" | b"setModalTransitionStyle:" | b"setVideoQuality:"
                | b"setVideoMaximumDuration:" | b"setImageExportPreset:" | b"setVideoExportPreset:"
                | b"setModalInPresentation:" | b"setTitle:" | b"setOverrideUserInterfaceStyle:",
            ) => 0,
            (PhotoObject::Picker { .. } | PhotoObject::Alert { .. }, b"modalPresentationStyle") => 0,
            (PhotoObject::Picker { .. } | PhotoObject::Alert { .. }, b"isBeingPresented" | b"isBeingDismissed") => 0,
            (PhotoObject::Picker { .. } | PhotoObject::Alert { .. }, b"popoverPresentationController" | b"view" | b"viewIfLoaded") => 0,
            (PhotoObject::Picker { presentation, .. }, b"presentationController") => {
                if *presentation != 0 {
                    *presentation
                } else {
                    let presentation = guest.alloc(photo(PhotoObject::PresentationController {
                        controller: receiver,
                        delegate: 0,
                    }))?;
                    update!(PhotoObject::Picker { presentation: slot, .. } => *slot = presentation);
                    presentation
                }
            }
            (PhotoObject::PresentationController { delegate, .. }, b"delegate") => *delegate,
            (PhotoObject::PresentationController { .. }, b"setDelegate:") => {
                update!(PhotoObject::PresentationController { delegate, .. } => *delegate = x[2])
            }
            (PhotoObject::PresentationController { controller, .. }, b"presentedViewController") => *controller,
            // Results and item providers.
            (PhotoObject::PickerResult { provider, .. }, b"itemProvider") => *provider,
            (PhotoObject::PickerResult { identifier, .. }, b"assetIdentifier") => string(guest, &identifier.clone())?,
            (PhotoObject::ItemProvider { uti, .. }, b"registeredTypeIdentifiers") => {
                let item = guest.string(uti.as_bytes())?;
                guest.array(vec![item])?
            }
            (PhotoObject::ItemProvider { uti, .. }, b"registeredContentTypes") => {
                let item = guest.alloc(photo(PhotoObject::Type {
                    identifier: uti.as_bytes().to_vec(),
                }))?;
                guest.array(vec![item])?
            }
            (
                PhotoObject::ItemProvider { uti, .. },
                b"hasItemConformingToTypeIdentifier:" | b"hasRepresentationConformingToTypeIdentifier:fileOptions:",
            ) => {
                let wanted = guest.string_bytes(x[2]).unwrap_or_default();
                u64::from(imageio::conforms(uti, &String::from_utf8_lossy(&wanted)))
            }
            (PhotoObject::ItemProvider { name, .. }, b"suggestedName") => string(guest, &name.clone().into_bytes())?,
            (PhotoObject::ItemProvider { .. }, b"canLoadObjectOfClass:") => {
                u64::from(guest.class_address(SyntheticClass::UiImage) == x[2])
            }
            (
                PhotoObject::ItemProvider { uti, bytes, .. },
                b"loadDataRepresentationForTypeIdentifier:completionHandler:"
                | b"loadFileRepresentationForTypeIdentifier:completionHandler:"
                | b"loadInPlaceFileRepresentationForTypeIdentifier:completionHandler:"
                | b"loadItemForTypeIdentifier:options:completionHandler:",
            ) => {
                let wanted = guest.string_bytes(x[2]).unwrap_or_default();
                let block = if selector.starts_with(b"loadItem") { x[4] } else { x[3] };
                if block == 0 {
                    return Ok(Some(Reply::Value(0)));
                }
                if !imageio::conforms(uti, &String::from_utf8_lossy(&wanted)) {
                    let error = guest.alloc(ServiceObject::Error {
                        domain: b"NSItemProviderErrorDomain".to_vec(),
                        code: ITEM_UNAVAILABLE,
                        description: format!(
                            "Cannot load representation of type {}",
                            String::from_utf8_lossy(&wanted)
                        )
                        .into_bytes(),
                    })?;
                    let args = if selector.starts_with(b"loadInPlace") { [0, 0, error] } else { [0, error, 0] };
                    self.calls.push_back(Call::Block { block, args });
                    return Ok(Some(Reply::Value(0)));
                }
                let args = if selector.starts_with(b"loadData") {
                    [guest.data(&bytes.0)?, 0, 0]
                } else {
                    let extension = imageio::extension_and_mime(uti).map_or("jpeg", |(extension, _)| extension);
                    let path = self.temporary_file(extension, &bytes.0, container)?;
                    let url = guest.url(format!("file://{path}").as_bytes())?;
                    // `(url, error)`, or `(url, isInPlace, error)`.
                    [url, 0, 0]
                };
                self.calls.push_back(Call::Block { block, args });
                0
            }
            (PhotoObject::ItemProvider { bytes, .. }, b"loadObjectOfClass:completionHandler:") => {
                if x[3] == 0 {
                    return Ok(Some(Reply::Value(0)));
                }
                let image = match imageio::decode(&bytes.0) {
                    Ok(decoded) => new_image(guest, &decoded, 1.0)?,
                    Err(_) => 0,
                };
                self.calls.push_back(Call::Block { block: x[3], args: [image, 0, 0] });
                0
            }
            // Types.
            (PhotoObject::Type { identifier }, b"identifier") => string(guest, &identifier.clone())?,
            (PhotoObject::Type { identifier }, b"description" | b"debugDescription") => string(guest, &identifier.clone())?,
            (PhotoObject::Type { identifier }, b"preferredFilenameExtension" | b"preferredMIMEType") => {
                match imageio::extension_and_mime(&String::from_utf8_lossy(identifier)) {
                    Some((extension, mime)) => string(
                        guest,
                        if selector == b"preferredMIMEType" { mime.as_bytes() } else { extension.as_bytes() },
                    )?,
                    None => 0,
                }
            }
            (PhotoObject::Type { identifier }, b"conformsToType:" | b"isSubtypeOfType:" | b"isSupertypeOfType:") => {
                let other = match guest.object(x[2]) {
                    Some(ServiceObject::Photo(PhotoObject::Type { identifier })) => identifier.clone(),
                    _ => Vec::new(),
                };
                let (child, parent) = if selector == b"isSupertypeOfType:" {
                    (other, identifier.clone())
                } else {
                    (identifier.clone(), other)
                };
                let conforms = imageio::conforms(&String::from_utf8_lossy(&child), &String::from_utf8_lossy(&parent));
                u64::from(conforms && (selector == b"conformsToType:" || child != parent))
            }
            // Images.
            (PhotoObject::Image { .. }, b"initWithData:" | b"initWithData:scale:") => {
                let scale = if selector == b"initWithData:scale:" { args.d[0] } else { 1.0 };
                match guest.data_bytes(x[2]).and_then(|bytes| imageio::decode(&bytes).ok()) {
                    Some(decoded) => {
                        set_image(guest, receiver, &decoded, scale);
                        receiver
                    }
                    None => 0,
                }
            }
            (PhotoObject::Image { .. }, b"initWithContentsOfFile:") => {
                let path = guest.string_bytes(x[2]).unwrap_or_default();
                let path = String::from_utf8_lossy(&path).into_owned();
                match container.read_file(&path).and_then(|bytes| imageio::decode(bytes).ok()) {
                    Some(decoded) => {
                        set_image(guest, receiver, &decoded, 1.0);
                        receiver
                    }
                    None => 0,
                }
            }
            (PhotoObject::Image { .. }, b"initWithCGImage:" | b"initWithCGImage:scale:orientation:") => {
                let (new_scale, new_orientation) = if selector == b"initWithCGImage:" { (1.0, 0) } else { (args.d[0], x[3]) };
                match guest.object(x[2]) {
                    Some(ServiceObject::Photo(PhotoObject::CgImage { pixels: source })) => {
                        let source = source.clone();
                        update!(PhotoObject::Image { pixels, orientation, scale, .. } => {
                            *pixels = source;
                            *orientation = new_orientation;
                            *scale = positive(new_scale);
                        });
                        receiver
                    }
                    _ => 0,
                }
            }
            (PhotoObject::Image { pixels, orientation, scale, .. }, b"size") => {
                let (width, height) = imageio::oriented_size(
                    pixels.0.width(),
                    pixels.0.height(),
                    imageio::exif_orientation(*orientation),
                );
                return Ok(Some(Reply::Pair(f64::from(width) / scale, f64::from(height) / scale)));
            }
            (PhotoObject::Image { scale, .. }, b"scale") => return Ok(Some(Reply::Float(*scale))),
            (PhotoObject::Image { orientation, .. }, b"imageOrientation") => *orientation,
            (PhotoObject::Image { pixels, cg_image, .. }, b"CGImage") => {
                if *cg_image != 0 {
                    *cg_image
                } else {
                    let cg = guest.alloc(photo(PhotoObject::CgImage { pixels: pixels.clone() }))?;
                    update!(PhotoObject::Image { cg_image, .. } => *cg_image = cg);
                    cg
                }
            }
            (PhotoObject::Image { scale, .. }, b"imageRendererFormat") => guest.alloc(photo(PhotoObject::RendererFormat {
                scale: *scale,
                opaque: false,
            }))?,
            (PhotoObject::Image { .. }, b"images" | b"CIImage" | b"symbolConfiguration") => 0,
            (PhotoObject::Image { .. }, b"duration") => return Ok(Some(Reply::Float(0.0))),
            (PhotoObject::Image { .. }, b"renderingMode" | b"isSymbolImage" | b"hasContent") => {
                u64::from(selector == b"hasContent")
            }
            (
                PhotoObject::Image { .. },
                b"imageWithRenderingMode:" | b"imageFlippedForRightToLeftLayoutDirection" | b"imageWithHorizontallyFlippedOrientation",
            ) => receiver,
            // Alerts.
            (PhotoObject::Alert { .. }, b"addAction:") => {
                let action = x[2];
                update!(PhotoObject::Alert { actions, .. } => actions.push(action))
            }
            (PhotoObject::Alert { actions, .. }, b"actions") => guest.array(actions.clone())?,
            (PhotoObject::Alert { title, .. }, b"title") => string(guest, &title.clone())?,
            (PhotoObject::Alert { message, .. }, b"message") => string(guest, &message.clone())?,
            (PhotoObject::Alert { .. }, b"setMessage:") => {
                let text = guest.string_bytes(x[2]).unwrap_or_default();
                update!(PhotoObject::Alert { message, .. } => *message = text)
            }
            (PhotoObject::Alert { style, .. }, b"preferredStyle") => *style,
            (PhotoObject::Alert { preferred, .. }, b"preferredAction") => *preferred,
            (PhotoObject::Alert { .. }, b"setPreferredAction:") => {
                let action = x[2];
                update!(PhotoObject::Alert { preferred, .. } => *preferred = action)
            }
            (PhotoObject::Alert { .. }, b"textFields") => 0,
            (PhotoObject::Alert { .. }, b"addTextFieldWithConfigurationHandler:") => {
                return Err("UIAlertController text fields are unsupported.".into());
            }
            (PhotoObject::AlertAction { title, .. }, b"title") => string(guest, &title.clone())?,
            (PhotoObject::AlertAction { style, .. }, b"style") => *style,
            (PhotoObject::AlertAction { .. }, b"isEnabled") => 1,
            (PhotoObject::AlertAction { .. }, b"setEnabled:") => 0,
            // Block operations.
            (PhotoObject::BlockOperation { .. }, b"addExecutionBlock:") => {
                let block = x[2];
                update!(PhotoObject::BlockOperation { blocks } => blocks.push(block))
            }
            (PhotoObject::BlockOperation { blocks }, b"executionBlocks") => guest.array(blocks.clone())?,
            (PhotoObject::BlockOperation { .. }, b"addDependency:" | b"removeDependency:" | b"cancel" | b"isCancelled" | b"isReady") => {
                self.guest_operation_message(receiver, selector, x[2], None)
            }
            (PhotoObject::BlockOperation { .. }, b"dependencies") => {
                let dependencies = self
                    .operations
                    .iter()
                    .find(|operation| operation.address == receiver)
                    .map(|operation| operation.dependencies.clone())
                    .unwrap_or_default();
                guest.array(dependencies)?
            }
            (PhotoObject::BlockOperation { .. }, b"isFinished" | b"isExecuting") => {
                let state = self
                    .operations
                    .iter()
                    .find(|operation| operation.address == receiver)
                    .map(|operation| operation.state);
                u64::from(if selector == b"isFinished" {
                    state == Some(OperationState::Finished)
                } else {
                    state == Some(OperationState::Started)
                })
            }
            (PhotoObject::BlockOperation { .. }, b"isConcurrent" | b"isAsynchronous") => 0,
            (
                PhotoObject::BlockOperation { .. },
                b"setQueuePriority:" | b"setQualityOfService:" | b"setName:" | b"setCompletionBlock:",
            ) => 0,
            (PhotoObject::BlockOperation { .. }, b"start" | b"main" | b"waitUntilFinished") => {
                return Err(format!(
                    "-[NSBlockOperation {}] outside a queue is unsupported.",
                    String::from_utf8_lossy(selector)
                ));
            }
            // Image renderers.
            (PhotoObject::Renderer { .. }, b"initWithSize:" | b"initWithSize:format:") => {
                let format = if selector == b"initWithSize:format:" { x[2] } else { 0 };
                let (new_scale, new_opaque) = match guest.object(format) {
                    Some(ServiceObject::Photo(PhotoObject::RendererFormat { scale, opaque })) => (*scale, *opaque),
                    _ => (1.0, false),
                };
                let (w, h) = (args.d[0], args.d[1]);
                update!(PhotoObject::Renderer { width, height, scale, opaque } => {
                    *width = w;
                    *height = h;
                    *scale = positive(new_scale);
                    *opaque = new_opaque;
                });
                receiver
            }
            (PhotoObject::Renderer { .. }, b"initWithBounds:" | b"initWithBounds:format:") => {
                let format = if selector == b"initWithBounds:format:" { x[2] } else { 0 };
                let new_scale = match guest.object(format) {
                    Some(ServiceObject::Photo(PhotoObject::RendererFormat { scale, .. })) => *scale,
                    _ => 1.0,
                };
                let (w, h) = (args.d[2], args.d[3]);
                update!(PhotoObject::Renderer { width, height, scale, .. } => {
                    *width = w;
                    *height = h;
                    *scale = positive(new_scale);
                });
                receiver
            }
            (PhotoObject::Renderer { scale, opaque, .. }, b"format") => {
                guest.alloc(photo(PhotoObject::RendererFormat { scale: *scale, opaque: *opaque }))?
            }
            (PhotoObject::Renderer { width, height, scale, .. }, b"imageWithActions:") => {
                let pixel_width = (width * scale).round().max(1.0);
                let pixel_height = (height * scale).round().max(1.0);
                if pixel_width * pixel_height > 100_000_000.0 {
                    return Err("UIGraphicsImageRenderer is too large.".into());
                }
                let context = guest.alloc_counted(photo(PhotoObject::RendererContext {
                    canvas: Box::new(Canvas::new(pixel_width as u32, pixel_height as u32, *scale)),
                    saved: Vec::new(),
                    scale: *scale,
                }))?;
                let token = self.next_token;
                self.next_token += 1;
                self.continuations.insert(token, Continuation::RendererImage { context });
                return Ok(Some(Reply::CallBlock {
                    block: x[2],
                    args: [context, 0, 0],
                    token,
                }));
            }
            (PhotoObject::RendererFormat { scale, .. }, b"scale") => return Ok(Some(Reply::Float(*scale))),
            (PhotoObject::RendererFormat { .. }, b"setScale:") => {
                let new_scale = positive(args.d[0]);
                update!(PhotoObject::RendererFormat { scale, .. } => *scale = new_scale)
            }
            (PhotoObject::RendererFormat { opaque, .. }, b"opaque") => u64::from(*opaque),
            (PhotoObject::RendererFormat { .. }, b"setOpaque:") => {
                let new = x[2] & 0xff != 0;
                update!(PhotoObject::RendererFormat { opaque, .. } => *opaque = new)
            }
            (PhotoObject::RendererFormat { .. }, b"setPreferredRange:" | b"preferredRange") => 0,
            (PhotoObject::RendererContext { .. }, b"CGContext") => receiver,
            (PhotoObject::RendererContext { .. }, b"currentImage") => {
                let Some(ServiceObject::Photo(PhotoObject::RendererContext { canvas, scale, .. })) = guest.object(receiver) else {
                    return Ok(None);
                };
                let (pixels, scale) = (canvas.pixels.clone(), *scale);
                guest.alloc_counted(photo(PhotoObject::Image {
                    pixels: Pixels(Arc::new(pixels)),
                    orientation: 0,
                    scale,
                    cg_image: 0,
                }))?
            }
            (PhotoObject::Library, b"presentLimitedLibraryPickerFromViewController:") => 0,
            _ => return Ok(None),
        };
        Ok(Some(Reply::Value(value)))
    }

    /// The block of a [`Reply::CallBlock`] returned: finishes the call.
    pub fn block_returned(&mut self, token: u64, guest: &mut dyn ServicesGuest) -> Result<u64, String> {
        match self.continuations.remove(&token) {
            Some(Continuation::RendererImage { context }) => {
                let Some(ServiceObject::Photo(PhotoObject::RendererContext { canvas, scale, .. })) = guest.object(context) else {
                    return Err("The image renderer's context went away.".into());
                };
                let (pixels, scale) = (canvas.pixels.clone(), *scale);
                guest.alloc_counted(ServiceObject::Photo(PhotoObject::Image {
                    pixels: Pixels(Arc::new(pixels)),
                    orientation: 0,
                    scale,
                    cg_image: 0,
                }))
            }
            None => Err(format!("Unknown image renderer continuation {token}.")),
        }
    }

    /// Whether `object` is one of this module's objects, for the functions
    /// [`SHARED_FUNCTIONS`] lists.
    pub fn owns(guest: &dyn ServicesGuest, object: u64) -> bool {
        matches!(guest.object(object), Some(ServiceObject::Photo(_)))
    }

    /// A C function from [`PHOTO_FUNCTIONS`]. Returns `None` for a shared
    /// function called on an object this module doesn't own.
    pub fn function(
        &mut self,
        name: &str,
        args: &Args,
        guest: &mut dyn ServicesGuest,
        container: &mut Container,
    ) -> Result<Option<Reply>, String> {
        let x = &args.x;
        if SHARED_FUNCTIONS.contains(&name) && !Self::owns(guest, x[0]) {
            return Ok(None);
        }
        let photo = |object: PhotoObject| ServiceObject::Photo(object);
        let value = match name {
            "_UIImageJPEGRepresentation" | "_UIImagePNGRepresentation" => {
                let Some(ServiceObject::Photo(PhotoObject::Image { pixels, orientation, .. })) = guest.object(x[0]) else {
                    return Ok(Some(Reply::Value(0)));
                };
                let (pixels, orientation) = (pixels.clone(), *orientation);
                if pixels.0.width() == 0 || pixels.0.height() == 0 {
                    return Ok(Some(Reply::Value(0)));
                }
                let bytes = if name == "_UIImageJPEGRepresentation" {
                    imageio::encode_jpeg(&pixels.0, args.d[0], imageio::exif_orientation(orientation))?
                } else {
                    imageio::encode_png(&pixels.0)?
                };
                guest.data(&bytes)?
            }
            "_CGImageGetWidth" | "_CGImageGetHeight" => match guest.object(x[0]) {
                Some(ServiceObject::Photo(PhotoObject::CgImage { pixels })) => u64::from(if name == "_CGImageGetWidth" {
                    pixels.0.width()
                } else {
                    pixels.0.height()
                }),
                _ => 0,
            },
            "_CGImageRetain" => x[0],
            // The image keeps its CGImage, which lives as long as the app.
            "_CGImageRelease" => 0,
            "_CGImageSourceCreateWithData" => match guest.data_bytes(x[0]) {
                Some(bytes) => {
                    let uti = imageio::sniff(&bytes);
                    guest.alloc_counted(photo(PhotoObject::Source {
                        bytes: Bytes(Arc::new(bytes)),
                        uti,
                    }))?
                }
                None => 0,
            },
            "_CGImageSourceCreateWithURL" => {
                let text = guest.url_text(x[0]).unwrap_or_default();
                let path = file_path(&text);
                match container.read_file(&path) {
                    Some(bytes) => {
                        let bytes = bytes.to_vec();
                        let uti = imageio::sniff(&bytes);
                        guest.alloc_counted(photo(PhotoObject::Source {
                            bytes: Bytes(Arc::new(bytes)),
                            uti,
                        }))?
                    }
                    None => 0,
                }
            }
            "_CGImageSourceGetType" => match guest.object(x[0]) {
                Some(ServiceObject::Photo(PhotoObject::Source { uti: Some(uti), .. })) => {
                    let uti = *uti;
                    guest.string(uti.as_bytes())?
                }
                _ => 0,
            },
            "_CGImageSourceGetCount" => match guest.object(x[0]) {
                Some(ServiceObject::Photo(PhotoObject::Source { uti: Some(_), .. })) => 1,
                _ => 0,
            },
            // kCGImageStatusComplete, or kCGImageStatusUnknownType.
            "_CGImageSourceGetStatus" => match guest.object(x[0]) {
                Some(ServiceObject::Photo(PhotoObject::Source { uti: Some(_), .. })) => 0,
                _ => (-2_i64) as u64,
            },
            "_CGImageSourceCopyProperties" => match guest.object(x[0]) {
                Some(ServiceObject::Photo(PhotoObject::Source { bytes, .. })) => {
                    let mut properties = plist::Dictionary::new();
                    properties.insert("FileSize".into(), plist::Value::Integer((bytes.0.len() as i64).into()));
                    guest.plist_object(&plist::Value::Dictionary(properties))?
                }
                _ => 0,
            },
            "_CGImageSourceCopyPropertiesAtIndex" => match guest.object(x[0]) {
                Some(ServiceObject::Photo(PhotoObject::Source { bytes, .. })) => match properties(&bytes.0) {
                    Some(properties) if x[1] == 0 => guest.plist_object(&plist::Value::Dictionary(properties))?,
                    _ => 0,
                },
                _ => 0,
            },
            "_CGImageSourceCreateImageAtIndex" | "_CGImageSourceCreateThumbnailAtIndex" => {
                let Some(ServiceObject::Photo(PhotoObject::Source { bytes, .. })) = guest.object(x[0]) else {
                    return Ok(Some(Reply::Value(0)));
                };
                let Ok(decoded) = imageio::decode(&bytes.0) else {
                    return Ok(Some(Reply::Value(0)));
                };
                if x[1] != 0 {
                    return Ok(Some(Reply::Value(0)));
                }
                let mut pixels = decoded.pixels.clone();
                if name == "_CGImageSourceCreateThumbnailAtIndex" {
                    let options = guest.plist(x[2]).and_then(plist::Value::into_dictionary).unwrap_or_default();
                    let flag = |key: &str| options.get(key).and_then(plist::Value::as_boolean).unwrap_or(false);
                    if flag("kCGImageSourceCreateThumbnailWithTransform") {
                        pixels = Arc::new(imageio::apply_orientation(&pixels, decoded.orientation));
                    }
                    if let Some(max) = options
                        .get("kCGImageSourceThumbnailMaxPixelSize")
                        .and_then(|value| value.as_signed_integer().or_else(|| value.as_real().map(|v| v as i64)))
                        .filter(|&max| max > 0)
                    {
                        let max = max as u32;
                        if pixels.width() > max || pixels.height() > max {
                            pixels = Arc::new(image::imageops::thumbnail(&*pixels, max, max));
                        }
                    }
                }
                guest.alloc_counted(photo(PhotoObject::CgImage { pixels: Pixels(pixels) }))?
            }
            "_CGImageDestinationCreateWithData" | "_CGImageDestinationCreateWithURL" => {
                let uti = guest.string_bytes(x[1]).unwrap_or_default();
                let supported = uti == UTI_JPEG.as_bytes() || uti == UTI_PNG.as_bytes();
                if !supported {
                    eprintln!(
                        "ImageIO: writing {} images is unsupported.",
                        String::from_utf8_lossy(&uti)
                    );
                    return Ok(Some(Reply::Value(0)));
                }
                let target = if name == "_CGImageDestinationCreateWithData" {
                    Target::Data(x[0])
                } else {
                    Target::Path(file_path(&guest.url_text(x[0]).unwrap_or_default()))
                };
                guest.alloc_counted(photo(PhotoObject::Destination {
                    target,
                    uti,
                    images: Vec::new(),
                    properties: None,
                }))?
            }
            "_CGImageDestinationAddImage" | "_CGImageDestinationAddImageFromSource" => {
                let pending = if name == "_CGImageDestinationAddImage" {
                    let properties = guest.plist(x[2]).and_then(plist::Value::into_dictionary);
                    match guest.object(x[1]) {
                        Some(ServiceObject::Photo(PhotoObject::CgImage { pixels })) => Some(Pending::Image {
                            pixels: pixels.clone(),
                            properties,
                        }),
                        _ => None,
                    }
                } else {
                    let properties = guest.plist(x[3]).and_then(plist::Value::into_dictionary);
                    match guest.object(x[1]) {
                        Some(ServiceObject::Photo(PhotoObject::Source { bytes, .. })) if x[2] == 0 => {
                            Some(Pending::Source {
                                bytes: bytes.clone(),
                                properties,
                            })
                        }
                        _ => None,
                    }
                };
                if let Some(pending) = pending
                    && let Some(ServiceObject::Photo(PhotoObject::Destination { images, .. })) = guest.object_mut(x[0])
                {
                    images.push(pending);
                }
                0
            }
            "_CGImageDestinationSetProperties" => {
                let new = guest.plist(x[1]).and_then(plist::Value::into_dictionary);
                if let Some(ServiceObject::Photo(PhotoObject::Destination { properties, .. })) = guest.object_mut(x[0]) {
                    *properties = new;
                }
                0
            }
            "_CGImageDestinationFinalize" => {
                let Some(ServiceObject::Photo(PhotoObject::Destination {
                    target,
                    uti,
                    images,
                    properties,
                })) = guest.object(x[0]).cloned()
                else {
                    return Ok(Some(Reply::Value(0)));
                };
                let Some(first) = images.first() else {
                    return Ok(Some(Reply::Value(0)));
                };
                let bytes = match finalize(&uti, first, properties.as_ref()) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        eprintln!("ImageIO: CGImageDestinationFinalize failed: {error}");
                        return Ok(Some(Reply::Value(0)));
                    }
                };
                let written = match target {
                    Target::Data(data) => guest.set_data_bytes(data, &bytes)?,
                    Target::Path(path) => container.write_file(&path, &bytes).is_ok(),
                };
                u64::from(written)
            }
            "_CGContextTranslateCTM" | "_CGContextScaleCTM" => {
                let (a, b) = (args.d[0], args.d[1]);
                if let Some(ServiceObject::Photo(PhotoObject::RendererContext { canvas, .. })) = guest.object_mut(x[0]) {
                    if name == "_CGContextTranslateCTM" {
                        canvas.translate(a, b);
                    } else {
                        canvas.scale(a, b);
                    }
                }
                0
            }
            "_CGContextSaveGState" | "_CGContextRestoreGState" => {
                if let Some(ServiceObject::Photo(PhotoObject::RendererContext { canvas, saved, .. })) = guest.object_mut(x[0]) {
                    if name == "_CGContextSaveGState" {
                        saved.push(canvas.ctm);
                    } else if let Some(ctm) = saved.pop() {
                        canvas.ctm = ctm;
                    }
                }
                0
            }
            "_CGContextDrawImage" => {
                let rect = [args.d[0], args.d[1], args.d[2], args.d[3]];
                let source = match guest.object(x[1]) {
                    Some(ServiceObject::Photo(PhotoObject::CgImage { pixels })) => pixels.clone(),
                    _ => return Ok(Some(Reply::Value(0))),
                };
                if let Some(ServiceObject::Photo(PhotoObject::RendererContext { canvas, .. })) = guest.object_mut(x[0]) {
                    canvas.draw_image(rect, &source.0)?;
                }
                0
            }
            _ => return Ok(None),
        };
        Ok(Some(Reply::Value(value)))
    }
}

/// A new instance of a class, before its initializer runs.
pub fn new_instance(class: SyntheticClass) -> Option<PhotoObject> {
    Some(match class {
        SyntheticClass::PhPickerConfiguration => PhotoObject::Configuration {
            limit: 1,
            filter: Filter::any(),
        },
        SyntheticClass::PhPickerViewController => PhotoObject::Picker {
            kind: PickerKind::PhPicker {
                limit: 1,
                filter: Filter::any(),
            },
            delegate: 0,
            state: PickerState::Idle,
            presentation: 0,
        },
        SyntheticClass::UiImagePickerController => PhotoObject::Picker {
            kind: PickerKind::ImagePicker {
                source: SOURCE_PHOTO_LIBRARY,
                media_types: vec![b"public.image".to_vec()],
                allows_editing: false,
            },
            delegate: 0,
            state: PickerState::Idle,
            presentation: 0,
        },
        SyntheticClass::UiImage => PhotoObject::Image {
            pixels: Pixels(Arc::new(RgbaImage::new(0, 0))),
            orientation: 0,
            scale: 1.0,
            cg_image: 0,
        },
        SyntheticClass::NsBlockOperation => PhotoObject::BlockOperation { blocks: Vec::new() },
        SyntheticClass::UiGraphicsImageRenderer => PhotoObject::Renderer {
            width: 0.0,
            height: 0.0,
            scale: 1.0,
            opaque: false,
        },
        SyntheticClass::UiGraphicsImageRendererFormat => PhotoObject::RendererFormat {
            scale: 1.0,
            opaque: false,
        },
        SyntheticClass::UiAlertController => PhotoObject::Alert {
            title: Vec::new(),
            message: Vec::new(),
            style: 1,
            actions: Vec::new(),
            preferred: 0,
            state: PickerState::Idle,
        },
        _ => return None,
    })
}

/// A copy of an object without its pixel buffers, for matching on.
fn shallow(object: &PhotoObject) -> PhotoObject {
    match object {
        PhotoObject::RendererContext { saved, scale, .. } => PhotoObject::RendererContext {
            canvas: Box::new(Canvas::new(1, 1, *scale)),
            saved: saved.clone(),
            scale: *scale,
        },
        other => other.clone(),
    }
}

fn positive(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 { scale } else { 1.0 }
}

fn picker_limit(object: Option<&ServiceObject>) -> usize {
    match object {
        Some(ServiceObject::Photo(PhotoObject::Picker {
            kind: PickerKind::PhPicker { limit, .. },
            ..
        })) => *limit as usize,
        _ => 1,
    }
}

/// `NSProcessInfo.globallyUniqueString`: a UUID, the process identifier, and
/// a counter, as Foundation formats it. The values repeat from run to run.
pub fn globally_unique_string() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let count = NEXT.fetch_add(1, Ordering::Relaxed);
    let uuid = photo_identifier(&format!("globally-unique-{count}"));
    format!("{uuid}-1234-{count:016X}")
}

/// A stable local identifier for a library photo.
fn photo_identifier(name: &str) -> String {
    let mut state: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        state = (state ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
    }
    let hex = format!("{state:016X}{:016X}", state.rotate_left(29) ^ 0x9E37_79B9_7F4A_7C15);
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

/// The guest path of a `file:` URL or a plain path.
fn file_path(text: &[u8]) -> String {
    let text = String::from_utf8_lossy(text);
    let path = text.strip_prefix("file://").unwrap_or(&text);
    url_decode(path)
}

fn url_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && let Some(hex) = text.get(index + 1..index + 3)
            && let Ok(value) = u8::from_str_radix(hex, 16)
        {
            out.push(value);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A new `UIImage` of decoded pixels.
fn new_image(guest: &mut dyn ServicesGuest, decoded: &Decoded, scale: f64) -> Result<u64, String> {
    guest.alloc_counted(ServiceObject::Photo(PhotoObject::Image {
        pixels: Pixels(decoded.pixels.clone()),
        orientation: imageio::ui_orientation(decoded.orientation),
        scale: positive(scale),
        cg_image: 0,
    }))
}

fn set_image(guest: &mut dyn ServicesGuest, image: u64, decoded: &Decoded, new_scale: f64) {
    if let Some(ServiceObject::Photo(PhotoObject::Image {
        pixels,
        orientation,
        scale,
        cg_image,
    })) = guest.object_mut(image)
    {
        *pixels = Pixels(decoded.pixels.clone());
        *orientation = imageio::ui_orientation(decoded.orientation);
        *scale = positive(new_scale);
        *cg_image = 0;
    }
}

/// `CGImageSourceCopyPropertiesAtIndex`'s dictionary for encoded image data.
pub fn properties(bytes: &[u8]) -> Option<plist::Dictionary> {
    let uti = imageio::sniff(bytes)?;
    let (width, height, orientation, has_alpha) = imageio::probe(bytes)?;
    let int = |value: i64| plist::Value::Integer(value.into());
    let mut properties = plist::Dictionary::new();
    properties.insert("PixelWidth".into(), int(i64::from(width)));
    properties.insert("PixelHeight".into(), int(i64::from(height)));
    properties.insert("ColorModel".into(), plist::Value::String("RGB".into()));
    properties.insert("Depth".into(), int(8));
    properties.insert("DPIWidth".into(), int(72));
    properties.insert("DPIHeight".into(), int(72));
    if has_alpha {
        properties.insert("HasAlpha".into(), plist::Value::Boolean(true));
    }
    let explicit = uti == UTI_JPEG && imageio::jpeg_orientation(bytes).is_some();
    if explicit {
        properties.insert("Orientation".into(), int(i64::from(orientation)));
        let mut tiff = plist::Dictionary::new();
        tiff.insert("Orientation".into(), int(i64::from(orientation)));
        properties.insert("{TIFF}".into(), plist::Value::Dictionary(tiff));
    }
    if uti == UTI_JPEG {
        let mut exif = plist::Dictionary::new();
        exif.insert("PixelXDimension".into(), int(i64::from(width)));
        exif.insert("PixelYDimension".into(), int(i64::from(height)));
        exif.insert("ColorSpace".into(), int(1));
        properties.insert("{Exif}".into(), plist::Value::Dictionary(exif));
        properties.insert("{JFIF}".into(), plist::Value::Dictionary(plist::Dictionary::new()));
    } else if uti == UTI_PNG {
        properties.insert("{PNG}".into(), plist::Value::Dictionary(plist::Dictionary::new()));
    }
    Some(properties)
}

/// The orientation a properties dictionary sets, at the top level or in
/// `{TIFF}`.
fn orientation_property(properties: Option<&plist::Dictionary>) -> Option<u8> {
    let properties = properties?;
    let number = |value: &plist::Value| {
        value
            .as_signed_integer()
            .or_else(|| value.as_real().map(|value| value as i64))
            .and_then(|value| u8::try_from(value).ok())
            .filter(|value| (1..=8).contains(value))
    };
    properties.get("Orientation").and_then(number).or_else(|| {
        properties
            .get("{TIFF}")
            .and_then(plist::Value::as_dictionary)
            .and_then(|tiff| tiff.get("Orientation"))
            .and_then(number)
    })
}

fn quality_property(properties: Option<&plist::Dictionary>) -> Option<f64> {
    properties?.get("kCGImageDestinationLossyCompressionQuality").and_then(|value| {
        value
            .as_real()
            .or_else(|| value.as_signed_integer().map(|value| value as f64))
    })
}

/// Encodes a destination's first image as `uti`.
fn finalize(uti: &[u8], image: &Pending, destination: Option<&plist::Dictionary>) -> Result<Vec<u8>, String> {
    let jpeg = uti == UTI_JPEG.as_bytes();
    match image {
        Pending::Source { bytes, properties } => {
            let orientation = orientation_property(properties.as_ref()).or_else(|| orientation_property(destination));
            let quality = quality_property(properties.as_ref()).or_else(|| quality_property(destination));
            let source_uti = imageio::sniff(&bytes.0);
            if jpeg && source_uti == Some(UTI_JPEG) && quality.is_none() {
                // Rewrite the metadata and keep the compressed image.
                let orientation = orientation.or_else(|| imageio::jpeg_orientation(&bytes.0));
                return imageio::with_jpeg_orientation(&bytes.0, orientation).ok_or_else(|| "malformed JPEG".into());
            }
            if !jpeg && source_uti == Some(UTI_PNG) {
                return Ok(bytes.0.to_vec());
            }
            let decoded = imageio::decode(&bytes.0)?;
            if jpeg {
                imageio::encode_jpeg(
                    &decoded.pixels,
                    quality.unwrap_or(0.9),
                    orientation.unwrap_or(decoded.orientation),
                )
            } else {
                imageio::encode_png(&decoded.pixels)
            }
        }
        Pending::Image { pixels, properties } => {
            let orientation = orientation_property(properties.as_ref())
                .or_else(|| orientation_property(destination))
                .unwrap_or(1);
            let quality = quality_property(properties.as_ref())
                .or_else(|| quality_property(destination))
                .unwrap_or(0.9);
            if jpeg {
                imageio::encode_jpeg(&pixels.0, quality, orientation)
            } else {
                imageio::encode_png(&pixels.0)
            }
        }
    }
}

/// Whether an object answers `selector`, for `respondsToSelector:`.
fn responds(object: &PhotoObject, selector: &[u8]) -> bool {
    match object {
        PhotoObject::Picker { .. } => matches!(
            selector,
            b"delegate" | b"setDelegate:" | b"presentationController" | b"configuration" | b"sourceType" | b"setSourceType:"
        ),
        PhotoObject::ItemProvider { .. } => {
            block_argument(selector).is_some()
                || matches!(
                    selector,
                    b"hasItemConformingToTypeIdentifier:" | b"registeredTypeIdentifiers" | b"suggestedName" | b"canLoadObjectOfClass:"
                )
        }
        PhotoObject::Image { .. } => matches!(selector, b"size" | b"scale" | b"CGImage" | b"imageOrientation"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_the_sample_photos() {
        let photos = samples();
        let names: Vec<_> = photos.iter().map(|photo| photo.name.as_str()).collect();
        assert_eq!(names, ["Sunrise.jpg", "Meadow.png", "Lagoon.jpg", "Peaks.png"]);
        let sizes: Vec<_> = photos.iter().map(|photo| (photo.width, photo.height)).collect();
        assert_eq!(sizes, [(1200, 800), (800, 600), (640, 960), (1024, 1024)]);
        let lagoon = imageio::decode(&photos[2].bytes.0).unwrap();
        assert_eq!(lagoon.orientation, 6);
        assert_eq!(lagoon.pixels.dimensions(), (960, 640));
        // Upright, the top is coral and the bottom teal.
        let upright = imageio::apply_orientation(&lagoon.pixels, 6);
        let top = upright.get_pixel(320, 100).0;
        let bottom = upright.get_pixel(320, 900).0;
        assert!(top[0] > 200 && top[2] < 130, "{top:?}");
        assert!(bottom[0] < 60 && bottom[2] > 130, "{bottom:?}");
    }

    #[test]
    fn answers_pickers_as_scripted() {
        let library = samples();
        let PickPolicy::Script(answers) = PickPolicy::parse("first; meadow , peaks.PNG ;cancel;all").unwrap() else {
            panic!("expected a script");
        };
        assert_eq!(resolve(&answers[0], &library, 1).unwrap(), Some(vec![0]));
        assert_eq!(resolve(&answers[1], &library, 0).unwrap(), Some(vec![1, 3]));
        assert_eq!(resolve(&answers[1], &library, 1).unwrap(), Some(vec![1]));
        assert_eq!(resolve(&answers[2], &library, 1).unwrap(), None);
        assert_eq!(resolve(&answers[3], &library, 3).unwrap(), Some(vec![0, 1, 2]));
        assert_eq!(resolve(&Answer::Last, &library, 1).unwrap(), Some(vec![3]));
        assert!(resolve(&Answer::Names(vec!["Beach".into()]), &library, 1).is_err());
        assert_eq!(resolve(&Answer::First, &[], 1).unwrap(), None);
    }

    #[test]
    fn reports_image_properties() {
        let photos = samples();
        let lagoon = properties(&photos[2].bytes.0).unwrap();
        assert_eq!(lagoon.get("PixelWidth").and_then(plist::Value::as_signed_integer), Some(960));
        assert_eq!(lagoon.get("Orientation").and_then(plist::Value::as_signed_integer), Some(6));
        let meadow = properties(&photos[1].bytes.0).unwrap();
        assert_eq!(meadow.get("PixelHeight").and_then(plist::Value::as_signed_integer), Some(600));
        assert!(meadow.get("Orientation").is_none());
        // Copying a JPEG with the original metadata keeps its orientation and
        // pixels, as image_picker does after re-encoding.
        let decoded = imageio::decode(&photos[2].bytes.0).unwrap();
        let encoded = imageio::encode_jpeg(&decoded.pixels, 1.0, 6).unwrap();
        let copied = finalize(
            UTI_JPEG.as_bytes(),
            &Pending::Source {
                bytes: Bytes(Arc::new(encoded)),
                properties: Some(lagoon),
            },
            None,
        )
        .unwrap();
        assert_eq!(imageio::probe(&copied), Some((960, 640, 6, false)));
    }

    #[derive(Default)]
    struct Guest {
        objects: BTreeMap<u64, ServiceObject>,
        strings: BTreeMap<u64, Vec<u8>>,
        arrays: BTreeMap<u64, Vec<u64>>,
        next: u64,
    }

    impl Guest {
        fn id(&mut self) -> u64 {
            self.next += 16;
            0x1000 + self.next
        }
    }

    impl ServicesGuest for Guest {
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
        fn number(&mut self, _value: i64) -> Result<u64, String> {
            Ok(self.id())
        }
        fn number_value(&self, _object: u64) -> Option<i64> {
            None
        }
        fn array(&mut self, items: Vec<u64>) -> Result<u64, String> {
            let id = self.id();
            self.arrays.insert(id, items);
            Ok(id)
        }
        fn array_items(&self, object: u64) -> Option<Vec<u64>> {
            self.arrays.get(&object).cloned()
        }
        fn plist(&self, _object: u64) -> Option<plist::Value> {
            None
        }
        fn plist_object(&mut self, _value: &plist::Value) -> Result<u64, String> {
            Ok(self.id())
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
        fn url_text(&self, object: u64) -> Option<Vec<u8>> {
            self.strings.get(&object).cloned()
        }
        fn url(&mut self, text: &[u8]) -> Result<u64, String> {
            self.string(text)
        }
        fn data_bytes(&self, object: u64) -> Option<Vec<u8>> {
            self.strings.get(&object).cloned()
        }
    }

    fn args(x: &[u64]) -> Args {
        let mut registers = [0; 8];
        registers[..x.len()].copy_from_slice(x);
        Args {
            x: registers,
            d0: 0.0,
            d: [0.0; 8],
            now: 0,
        }
    }

    fn value(reply: Option<Reply>) -> u64 {
        match reply {
            Some(Reply::Value(value)) => value,
            other => panic!("unexpected reply {other:?}"),
        }
    }

    #[test]
    fn delivers_picked_photos_to_the_picker_delegate() {
        const DELEGATE: u64 = 0xdead_0000;
        const BLOCK: u64 = 0xb10c_0000;
        let mut guest = Guest::default();
        let mut container = Container::new();
        let mut photos = Photos::with(
            LibrarySource::Samples,
            PickPolicy::parse("Meadow,Peaks;cancel").unwrap(),
        );
        let mut class = |photos: &mut Photos, guest: &mut Guest, class, selector: &[u8], x: &[u64]| {
            value(photos.class_message(class, selector, &args(x), guest, &mut container).unwrap())
        };
        let configuration = class(&mut photos, &mut guest, SyntheticClass::PhPickerConfiguration, b"alloc", &[]);
        let images = class(&mut photos, &mut guest, SyntheticClass::PhPickerFilter, b"imagesFilter", &[]);
        let picker = class(&mut photos, &mut guest, SyntheticClass::PhPickerViewController, b"alloc", &[]);
        let mut container = Container::new();
        let mut send = |photos: &mut Photos, guest: &mut Guest, receiver, selector: &[u8], x: &[u64]| {
            let mut registers = vec![receiver, 0];
            registers.extend_from_slice(x);
            photos
                .instance_message(receiver, selector, &args(&registers), guest, &mut container)
                .unwrap()
        };
        send(&mut photos, &mut guest, configuration, b"setSelectionLimit:", &[0]);
        send(&mut photos, &mut guest, configuration, b"setFilter:", &[images]);
        send(&mut photos, &mut guest, picker, b"initWithConfiguration:", &[configuration]);
        send(&mut photos, &mut guest, picker, b"setDelegate:", &[DELEGATE]);
        assert_eq!(
            guest.object(picker),
            Some(&ServiceObject::Photo(PhotoObject::Picker {
                kind: PickerKind::PhPicker {
                    limit: 0,
                    filter: Filter {
                        images: true,
                        ..Filter::default()
                    }
                },
                delegate: DELEGATE,
                state: PickerState::Idle,
                presentation: 0,
            }))
        );

        // UIKit presents the picker; the simulated user picks two photos.
        let mut container = Container::new();
        let Some(ServiceObject::Photo(object)) = guest.object_mut(picker) else {
            panic!("no picker");
        };
        object.set_presented(true);
        note_presented(picker);
        assert!(photos.has_work(false));
        let call = photos.next_call(true, &mut guest, &mut container).unwrap();
        let Some(Call::Message { receiver, candidates, .. }) = call else {
            panic!("expected the delegate message, got {call:?}");
        };
        assert_eq!(receiver, DELEGATE);
        assert_eq!(candidates[0].0, b"picker:didFinishPicking:");
        let results = guest.array_items(candidates[0].1[1]).unwrap();
        assert_eq!(results.len(), 2);
        assert!(!photos.has_work(true));

        // The second result's item provider loads Peaks.png's data.
        let Some(ServiceObject::Photo(PhotoObject::PickerResult { provider, .. })) = guest.object(results[1]).cloned() else {
            panic!("expected a picker result");
        };
        let image = guest.string(b"public.image").unwrap();
        let movie = guest.string(b"public.movie").unwrap();
        assert_eq!(
            value(send(&mut photos, &mut guest, provider, b"hasItemConformingToTypeIdentifier:", &[image])),
            1
        );
        assert_eq!(
            value(send(&mut photos, &mut guest, provider, b"hasItemConformingToTypeIdentifier:", &[movie])),
            0
        );
        send(
            &mut photos,
            &mut guest,
            provider,
            b"loadDataRepresentationForTypeIdentifier:completionHandler:",
            &[image, BLOCK],
        );
        let Some(Call::Block { block, args }) = photos.next_call(false, &mut guest, &mut container).unwrap() else {
            panic!("expected the completion handler");
        };
        assert_eq!(block, BLOCK);
        let bytes = guest.data_bytes(args[0]).unwrap();
        assert_eq!(imageio::probe(&bytes), Some((1024, 1024, 1, true)));
        assert_eq!(args[1], 0);
    }

    #[test]
    fn decodes_file_urls() {
        assert_eq!(file_path(b"file:///home/ycode/tmp/a%20b.jpg"), "/home/ycode/tmp/a b.jpg");
        assert_eq!(file_path(b"/home/ycode/x.png"), "/home/ycode/x.png");
        assert_eq!(photo_identifier("Sunrise.jpg").len(), 36);
    }
}
