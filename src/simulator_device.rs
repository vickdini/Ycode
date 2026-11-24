//! Simulated device profiles: screen geometry, safe areas, status bar, and the
//! traits and identifiers UIKit reports for each device.
//!
//! Sources:
//! - Screen sizes, scale factors, and size classes: Apple Human Interface
//!   Guidelines, "Layout", Specifications ("Device screen sizes and
//!   orientations" and "Size classes"), revision of March 7, 2025.
//!   <https://developer.apple.com/design/human-interface-guidelines/layout>
//!   That table still lists the earlier 834×1194 iPad Pro 11-inch. The M4
//!   model's 2420×1668 px panel at 2× comes from Apple's iPad Pro tech specs.
//!   <https://www.apple.com/ipad-pro/specs/>
//! - iPhone 16 family safe areas and status bar heights: "iPhone 16 Screen
//!   Sizes", Use Your Loaf (measured in the Xcode 16 simulator).
//!   <https://useyourloaf.com/blog/iphone-16-screen-sizes/>
//! - iPhone 14 safe areas and status bar height: "iPhone 14 Screen Sizes", Use
//!   Your Loaf. The iPhone 16e has the same 390×844 notched screen; no source
//!   measures it separately, so it reuses the iPhone 14 values.
//!   <https://useyourloaf.com/blog/iphone-14-screen-sizes/>
//!   <https://useyourloaf.com/blog/iphone-17-screen-sizes/>
//! - iPhone SE (2nd and 3rd generation): a 20 pt status bar and no other
//!   insets in portrait; landscape hides the status bar.
//! - iPad status bar heights and home-indicator insets: "Supporting New iPad
//!   Pro Models" and "iPad 2021 Screen Sizes", Use Your Loaf.
//!   <https://useyourloaf.com/blog/supporting-new-ipad-pro-models/>
//!   <https://useyourloaf.com/blog/ipad-2021-screen-sizes/>
//!   iPad Air and iPad mini point sizes: "iPad 2024 Screen Sizes", Use Your
//!   Loaf. Like the iPad Pro and iPad mini, the iPad Air has no home button,
//!   so it shares their 24 pt status bar and 20 pt home indicator.
//!   <https://useyourloaf.com/blog/ipad-2024-screen-sizes/>

use crate::simulator_canvas::RenderedFrame;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeviceOrientation {
    #[default]
    Portrait,
    Landscape,
}

impl DeviceOrientation {
    pub fn from_frame(frame: &RenderedFrame) -> Self {
        if frame.width > frame.height {
            Self::Landscape
        } else {
            Self::Portrait
        }
    }

    pub fn rotated(self) -> Self {
        match self {
            Self::Portrait => Self::Landscape,
            Self::Landscape => Self::Portrait,
        }
    }

    pub fn logical_size(self, device: DeviceProfile) -> [f64; 2] {
        let [width, height] = device.logical_size();
        match self {
            Self::Portrait => [width, height],
            Self::Landscape => [height, width],
        }
    }

    pub(crate) fn screen_rect(self, device: DeviceProfile) -> [u64; 4] {
        let [width, height] = self.logical_size(device);
        [0.0, 0.0, width, height].map(f64::to_bits)
    }

    pub(crate) fn interface_orientation(self) -> u64 {
        match self {
            Self::Portrait => 1,
            Self::Landscape => 3,
        }
    }
}

/// `UIUserInterfaceIdiom` values.
pub(crate) const IDIOM_PHONE: u64 = 0;
pub(crate) const IDIOM_PAD: u64 = 1;
/// `UIUserInterfaceSizeClass` values.
const COMPACT: u64 = 1;
const REGULAR: u64 = 2;

/// Geometry and identity of one simulated device, all in points.
struct DeviceSpec {
    option: &'static str,
    label: &'static str,
    /// The device type name Xcode gives the simulator.
    device_name: &'static str,
    /// `UIDevice.model`. Since iOS 16, `UIDevice.name` also returns it.
    model: &'static str,
    /// Hardware model identifier, reported as `SIMULATOR_MODEL_IDENTIFIER`.
    identifier: &'static str,
    portrait_size: [f64; 2],
    scale: f64,
    idiom: u64,
    /// Safe-area insets as `UIEdgeInsets`: top, left, bottom, right.
    portrait_insets: [f64; 4],
    landscape_insets: [f64; 4],
    /// Status bar heights in portrait and landscape; 0 means hidden.
    status_bar: [f64; 2],
    /// Horizontal and vertical size classes in portrait and landscape.
    portrait_size_classes: [u64; 2],
    landscape_size_classes: [u64; 2],
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeviceProfile {
    /// The default profile: a 390×844 iPhone 14 at 3×.
    #[default]
    StandardPhone,
    IphoneSe,
    Iphone16,
    Iphone16Plus,
    Iphone16e,
    Iphone16Pro,
    Iphone16ProMax,
    IpadPro11M4,
    IpadAir11M3,
    IpadAir13M3,
    IpadMiniA17Pro,
    Ipad9thGeneration,
}

impl DeviceProfile {
    pub const ALL: [Self; 12] = [
        Self::StandardPhone,
        Self::IphoneSe,
        Self::Iphone16,
        Self::Iphone16Plus,
        Self::Iphone16e,
        Self::Iphone16Pro,
        Self::Iphone16ProMax,
        Self::IpadPro11M4,
        Self::IpadAir11M3,
        Self::IpadAir13M3,
        Self::IpadMiniA17Pro,
        Self::Ipad9thGeneration,
    ];

    fn spec(self) -> &'static DeviceSpec {
        const NO_INSETS: [f64; 4] = [0.0; 4];
        const PHONE_SIZE_CLASSES: [u64; 2] = [COMPACT, REGULAR];
        const PAD_SIZE_CLASSES: [u64; 2] = [REGULAR, REGULAR];
        // Dynamic Island iPhones: 62 pt above (59 pt on the iPhone 16 and 16
        // Plus) and a 34 pt home indicator; landscape hides the status bar and
        // keeps the top inset on both sides.
        const DYNAMIC_ISLAND_PORTRAIT: [f64; 4] = [62.0, 0.0, 34.0, 0.0];
        const DYNAMIC_ISLAND_LANDSCAPE: [f64; 4] = [0.0, 62.0, 21.0, 62.0];
        const IPHONE_16_PORTRAIT: [f64; 4] = [59.0, 0.0, 34.0, 0.0];
        const IPHONE_16_LANDSCAPE: [f64; 4] = [0.0, 59.0, 21.0, 59.0];
        // iPads without a home button: a 24 pt status bar and a 20 pt home
        // indicator in both orientations; no side insets without a notch.
        const PAD_INSETS: [f64; 4] = [24.0, 0.0, 20.0, 0.0];
        // Notched 390×844 iPhones (iPhone 12 through 14): a 47 pt status bar
        // and home indicator; landscape keeps 47 pt on both sides.
        const NOTCH_PORTRAIT: [f64; 4] = [47.0, 0.0, 34.0, 0.0];
        const NOTCH_LANDSCAPE: [f64; 4] = [0.0, 47.0, 21.0, 47.0];
        match self {
            Self::StandardPhone => &DeviceSpec {
                option: "iphone",
                label: "iPhone (390 × 844)",
                device_name: "iPhone 14",
                model: "iPhone",
                identifier: "iPhone14,7",
                portrait_size: [390.0, 844.0],
                scale: 3.0,
                idiom: IDIOM_PHONE,
                portrait_insets: NOTCH_PORTRAIT,
                landscape_insets: NOTCH_LANDSCAPE,
                status_bar: [47.0, 0.0],
                portrait_size_classes: PHONE_SIZE_CLASSES,
                landscape_size_classes: [COMPACT, COMPACT],
            },
            Self::IphoneSe => &DeviceSpec {
                option: "iphone-se",
                label: "iPhone SE (3rd generation)",
                device_name: "iPhone SE (3rd generation)",
                model: "iPhone",
                identifier: "iPhone14,6",
                portrait_size: [375.0, 667.0],
                scale: 2.0,
                idiom: IDIOM_PHONE,
                // Home button: only the 20 pt status bar, which landscape
                // hides.
                portrait_insets: [20.0, 0.0, 0.0, 0.0],
                landscape_insets: NO_INSETS,
                status_bar: [20.0, 0.0],
                portrait_size_classes: PHONE_SIZE_CLASSES,
                landscape_size_classes: [COMPACT, COMPACT],
            },
            Self::Iphone16 => &DeviceSpec {
                option: "iphone-16",
                label: "iPhone 16",
                device_name: "iPhone 16",
                model: "iPhone",
                identifier: "iPhone17,3",
                portrait_size: [393.0, 852.0],
                scale: 3.0,
                idiom: IDIOM_PHONE,
                portrait_insets: IPHONE_16_PORTRAIT,
                landscape_insets: IPHONE_16_LANDSCAPE,
                status_bar: [54.0, 0.0],
                portrait_size_classes: PHONE_SIZE_CLASSES,
                landscape_size_classes: [COMPACT, COMPACT],
            },
            Self::Iphone16Plus => &DeviceSpec {
                option: "iphone-16-plus",
                label: "iPhone 16 Plus",
                device_name: "iPhone 16 Plus",
                model: "iPhone",
                identifier: "iPhone17,4",
                portrait_size: [430.0, 932.0],
                scale: 3.0,
                idiom: IDIOM_PHONE,
                portrait_insets: IPHONE_16_PORTRAIT,
                landscape_insets: IPHONE_16_LANDSCAPE,
                status_bar: [54.0, 0.0],
                portrait_size_classes: PHONE_SIZE_CLASSES,
                // Plus and Max iPhones are regular width in landscape.
                landscape_size_classes: [REGULAR, COMPACT],
            },
            Self::Iphone16e => &DeviceSpec {
                option: "iphone-16e",
                label: "iPhone 16e",
                device_name: "iPhone 16e",
                model: "iPhone",
                identifier: "iPhone17,5",
                portrait_size: [390.0, 844.0],
                scale: 3.0,
                idiom: IDIOM_PHONE,
                portrait_insets: NOTCH_PORTRAIT,
                landscape_insets: NOTCH_LANDSCAPE,
                status_bar: [47.0, 0.0],
                portrait_size_classes: PHONE_SIZE_CLASSES,
                landscape_size_classes: [COMPACT, COMPACT],
            },
            Self::Iphone16Pro => &DeviceSpec {
                option: "iphone-16-pro",
                label: "iPhone 16 Pro",
                device_name: "iPhone 16 Pro",
                model: "iPhone",
                identifier: "iPhone17,1",
                portrait_size: [402.0, 874.0],
                scale: 3.0,
                idiom: IDIOM_PHONE,
                portrait_insets: DYNAMIC_ISLAND_PORTRAIT,
                landscape_insets: DYNAMIC_ISLAND_LANDSCAPE,
                status_bar: [54.0, 0.0],
                portrait_size_classes: PHONE_SIZE_CLASSES,
                landscape_size_classes: [COMPACT, COMPACT],
            },
            Self::Iphone16ProMax => &DeviceSpec {
                option: "iphone-16-pro-max",
                label: "iPhone 16 Pro Max",
                device_name: "iPhone 16 Pro Max",
                model: "iPhone",
                identifier: "iPhone17,2",
                portrait_size: [440.0, 956.0],
                scale: 3.0,
                idiom: IDIOM_PHONE,
                portrait_insets: DYNAMIC_ISLAND_PORTRAIT,
                landscape_insets: DYNAMIC_ISLAND_LANDSCAPE,
                status_bar: [54.0, 0.0],
                portrait_size_classes: PHONE_SIZE_CLASSES,
                // Max-size iPhones are regular width in landscape.
                landscape_size_classes: [REGULAR, COMPACT],
            },
            Self::IpadPro11M4 => &DeviceSpec {
                option: "ipad-pro-11",
                label: "iPad Pro 11-inch (M4)",
                device_name: "iPad Pro 11-inch (M4)",
                model: "iPad",
                identifier: "iPad16,3",
                portrait_size: [834.0, 1210.0],
                scale: 2.0,
                idiom: IDIOM_PAD,
                portrait_insets: PAD_INSETS,
                landscape_insets: PAD_INSETS,
                status_bar: [24.0, 24.0],
                portrait_size_classes: PAD_SIZE_CLASSES,
                landscape_size_classes: PAD_SIZE_CLASSES,
            },
            Self::IpadAir11M3 => &DeviceSpec {
                option: "ipad-air-11",
                label: "iPad Air 11-inch (M3)",
                device_name: "iPad Air 11-inch (M3)",
                model: "iPad",
                identifier: "iPad15,3",
                portrait_size: [820.0, 1180.0],
                scale: 2.0,
                idiom: IDIOM_PAD,
                portrait_insets: PAD_INSETS,
                landscape_insets: PAD_INSETS,
                status_bar: [24.0, 24.0],
                portrait_size_classes: PAD_SIZE_CLASSES,
                landscape_size_classes: PAD_SIZE_CLASSES,
            },
            Self::IpadAir13M3 => &DeviceSpec {
                option: "ipad-air-13",
                label: "iPad Air 13-inch (M3)",
                device_name: "iPad Air 13-inch (M3)",
                model: "iPad",
                identifier: "iPad15,5",
                portrait_size: [1024.0, 1366.0],
                scale: 2.0,
                idiom: IDIOM_PAD,
                portrait_insets: PAD_INSETS,
                landscape_insets: PAD_INSETS,
                status_bar: [24.0, 24.0],
                portrait_size_classes: PAD_SIZE_CLASSES,
                landscape_size_classes: PAD_SIZE_CLASSES,
            },
            Self::IpadMiniA17Pro => &DeviceSpec {
                option: "ipad-mini",
                label: "iPad mini (A17 Pro)",
                device_name: "iPad mini (A17 Pro)",
                model: "iPad",
                identifier: "iPad16,1",
                portrait_size: [744.0, 1133.0],
                scale: 2.0,
                idiom: IDIOM_PAD,
                portrait_insets: PAD_INSETS,
                landscape_insets: PAD_INSETS,
                status_bar: [24.0, 24.0],
                portrait_size_classes: PAD_SIZE_CLASSES,
                landscape_size_classes: PAD_SIZE_CLASSES,
            },
            Self::Ipad9thGeneration => &DeviceSpec {
                option: "ipad-9th-gen",
                label: "iPad (9th generation)",
                device_name: "iPad (9th generation)",
                model: "iPad",
                identifier: "iPad12,1",
                portrait_size: [810.0, 1080.0],
                scale: 2.0,
                idiom: IDIOM_PAD,
                // Home button: only the 20 pt status bar.
                portrait_insets: [20.0, 0.0, 0.0, 0.0],
                landscape_insets: [20.0, 0.0, 0.0, 0.0],
                status_bar: [20.0, 20.0],
                portrait_size_classes: PAD_SIZE_CLASSES,
                landscape_size_classes: PAD_SIZE_CLASSES,
            },
        }
    }

    pub fn from_env() -> Result<Self, String> {
        match std::env::var_os("YCODE_DEVICE_PROFILE") {
            None => Ok(Self::default()),
            Some(value) => value.to_str().and_then(Self::from_option).ok_or_else(|| {
                let names: Vec<_> = Self::ALL.iter().map(|profile| profile.option()).collect();
                format!(
                    "Unknown YCODE_DEVICE_PROFILE {value:?}. Use one of: {}.",
                    names.join(", ")
                )
            }),
        }
    }

    pub fn from_option(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|profile| profile.option() == name)
    }

    /// The `YCODE_DEVICE_PROFILE` value that selects this profile.
    pub fn option(self) -> &'static str {
        self.spec().option
    }

    pub fn label(self) -> &'static str {
        self.spec().label
    }

    /// Portrait screen size in points.
    pub fn logical_size(self) -> [f64; 2] {
        self.spec().portrait_size
    }

    pub(crate) fn display_scale(self) -> f64 {
        self.spec().scale
    }

    pub(crate) fn idiom(self) -> u64 {
        self.spec().idiom
    }

    pub(crate) fn model(self) -> &'static str {
        self.spec().model
    }

    pub(crate) fn device_name(self) -> &'static str {
        self.spec().device_name
    }

    pub(crate) fn model_identifier(self) -> &'static str {
        self.spec().identifier
    }

    /// Window safe-area insets as `UIEdgeInsets` (top, left, bottom, right).
    pub fn safe_area_insets(self, orientation: DeviceOrientation) -> [f64; 4] {
        match orientation {
            DeviceOrientation::Portrait => self.spec().portrait_insets,
            DeviceOrientation::Landscape => self.spec().landscape_insets,
        }
    }

    /// Status bar height in points; 0 when the status bar is hidden.
    pub fn status_bar_height(self, orientation: DeviceOrientation) -> f64 {
        self.spec().status_bar[usize::from(orientation == DeviceOrientation::Landscape)]
    }

    /// Whether the device has a home indicator instead of a home button.
    pub fn has_home_indicator(self) -> bool {
        self.spec().portrait_insets[2] > 0.0
    }

    /// Whether the device is an iPhone with a Dynamic Island, whose 54 pt
    /// status bar sits beside the island.
    pub fn has_dynamic_island(self) -> bool {
        self.idiom() == IDIOM_PHONE && self.spec().status_bar[0] == 54.0
    }

    /// Horizontal and vertical `UIUserInterfaceSizeClass` values.
    pub(crate) fn size_classes(self, orientation: DeviceOrientation) -> [u64; 2] {
        match orientation {
            DeviceOrientation::Portrait => self.spec().portrait_size_classes,
            DeviceOrientation::Landscape => self.spec().landscape_size_classes,
        }
    }

    /// Simulator environment variables, as the Xcode simulator sets them.
    pub(crate) fn environment(self, name: &[u8]) -> Option<String> {
        let [width, height] = self.logical_size();
        let scale = self.display_scale();
        Some(match name {
            b"SIMULATOR_MODEL_IDENTIFIER" => self.model_identifier().to_owned(),
            b"SIMULATOR_DEVICE_NAME" => self.device_name().to_owned(),
            b"SIMULATOR_RUNTIME_VERSION" => "18.5".to_owned(),
            b"SIMULATOR_MAINSCREEN_WIDTH" => format!("{}", width * scale),
            b"SIMULATOR_MAINSCREEN_HEIGHT" => format!("{}", height * scale),
            b"SIMULATOR_MAINSCREEN_SCALE" => format!("{scale:.6}"),
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_options_round_trip() {
        for profile in DeviceProfile::ALL {
            assert_eq!(DeviceProfile::from_option(profile.option()), Some(profile));
        }
        assert_eq!(DeviceProfile::from_option("ipad"), None);
    }

    #[test]
    fn safe_areas_fit_the_screen_and_include_the_status_bar() {
        for profile in DeviceProfile::ALL {
            for orientation in [DeviceOrientation::Portrait, DeviceOrientation::Landscape] {
                let [width, height] = orientation.logical_size(profile);
                let [top, left, bottom, right] = profile.safe_area_insets(orientation);
                assert!(left + right < width / 2.0 && top + bottom < height / 2.0);
                assert!(top >= profile.status_bar_height(orientation), "{profile:?}");
            }
        }
    }

    #[test]
    fn the_default_iphone_and_se_report_their_system_insets() {
        use DeviceOrientation::{Landscape, Portrait};
        let phone = DeviceProfile::default();
        assert_eq!(phone.safe_area_insets(Portrait), [47.0, 0.0, 34.0, 0.0]);
        assert_eq!(phone.safe_area_insets(Landscape), [0.0, 47.0, 21.0, 47.0]);
        assert_eq!(phone.status_bar_height(Portrait), 47.0);
        assert_eq!(phone.status_bar_height(Landscape), 0.0);
        let se = DeviceProfile::IphoneSe;
        assert_eq!(se.safe_area_insets(Portrait), [20.0, 0.0, 0.0, 0.0]);
        assert_eq!(se.safe_area_insets(Landscape), [0.0; 4]);
        assert_eq!(se.status_bar_height(Portrait), 20.0);
        assert_eq!(se.status_bar_height(Landscape), 0.0);
    }

    #[test]
    fn ipads_report_the_pad_idiom_and_regular_size_classes() {
        let pad = DeviceProfile::IpadPro11M4;
        assert_eq!(pad.idiom(), IDIOM_PAD);
        assert_eq!(pad.model(), "iPad");
        assert_eq!(
            pad.size_classes(DeviceOrientation::Landscape),
            [REGULAR, REGULAR]
        );
        assert_eq!(pad.logical_size(), [834.0, 1210.0]);
        let phone = DeviceProfile::Iphone16ProMax;
        assert_eq!(phone.idiom(), IDIOM_PHONE);
        assert_eq!(
            phone.size_classes(DeviceOrientation::Portrait),
            [COMPACT, REGULAR]
        );
        assert_eq!(
            phone.size_classes(DeviceOrientation::Landscape),
            [REGULAR, COMPACT]
        );
        assert_eq!(
            phone.environment(b"SIMULATOR_MAINSCREEN_HEIGHT").as_deref(),
            Some("2868")
        );
    }
}
