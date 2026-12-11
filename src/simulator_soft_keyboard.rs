//! The on-screen (software) keyboard.
//!
//! When a text input becomes first responder and no hardware keyboard is
//! connected, UIKit slides a keyboard up from the bottom of the screen and
//! posts its notifications: `UIKeyboardWillChangeFrameNotification` and
//! `UIKeyboardWillShowNotification` as it starts, and
//! `UIKeyboardDidChangeFrameNotification` and `UIKeyboardDidShowNotification`
//! when the animation ends, with the keyboard's begin and end frames in screen
//! coordinates, the animation's duration and curve, and whether the keyboard
//! belongs to the app. Resigning first responder hides it with the matching
//! `…Hide…` notifications. Flutter's `FlutterViewController` listens for them
//! and turns the end frame into `MediaQuery.viewInsets.bottom`.
//!
//! Ycode draws its own keyboard over the app's frames: a generic QWERTY
//! layout with letters, shift and caps lock, the numbers and symbols planes,
//! a number pad, space, return, and delete, in the device's light or dark
//! appearance. The drawing is original; it only follows the usual key
//! arrangement. Touches that start on the keyboard stay with it and type into
//! the focused text input with `insertText:` and `deleteBackward`, as UIKit
//! does; return first asks `shouldChangeTextInRange:replacementText:`, where
//! Flutter performs the field's text input action. The heights are those measured in Apple's Simulator (iOS 18.5) for
//! each device, with and without the QuickType bar, which appears unless the
//! input turns autocorrection off.
//!
//! Apple's Simulator shows the keyboard only while no hardware keyboard is
//! connected (I/O ▸ Keyboard ▸ Connect Hardware Keyboard, ⇧⌘K), or after
//! Toggle Software Keyboard (⌘K). [`KeyboardSetting`] carries those choices;
//! `YCODE_SOFTWARE_KEYBOARD=on` disconnects the hardware keyboard in headless
//! runs, which keep a connected one by default.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use eframe::egui::{Rect, pos2};
use tiny_skia::{FillRule, Path, PathBuilder, Pixmap, Transform};

use crate::simulator_accessibility::{Answer, Message, RawNode, Want};
use crate::simulator_bezel::{TextAlign, fill, fill_text, round_rect_path};
use crate::simulator_canvas::RenderedFrame;
use crate::simulator_device::{DeviceOrientation, DeviceProfile};

/// `UIKeyboardAnimationCurveUserInfoKey`: UIKit's private keyboard curve, 7.
pub const ANIMATION_CURVE: i64 = 7;
/// `UIKeyboardAnimationDurationUserInfoKey` for showing and hiding, 0.25 s,
/// measured in Apple's Simulator.
const ANIMATION_NS: u64 = 250_000_000;
/// How long the keyboard slides. Curve 7 makes UIKit animate with a
/// `CASpringAnimation` of mass 3, stiffness 1000, damping 500, and no initial
/// velocity, whose `duration` is 0.5 s (its settling duration 0.6 s), as a
/// view animated with the notification's duration and curve reports in
/// Apple's Simulator (iOS 18.5). The Did notifications follow when it ends;
/// Apple's arrive 0.54 to 0.62 s after the Will ones.
const SLIDE_NS: u64 = 500_000_000;
/// A frame of the slide, at 60 Hz.
const SLIDE_FRAME_NS: u64 = 16_666_667;
/// When the focus moves to an input with a keyboard of another height,
/// Apple's Simulator posts the Show notifications for the change, then about
/// this much later a second set with the new frame as both begin and end
/// (25 ms for UIKit text fields, 36 ms for a Flutter 3.50 app).
const SECOND_SET_NS: u64 = 25_000_000;
/// A text input that loses first responder hides the keyboard only if no
/// other one takes it within this time, as when the focus moves between two
/// fields.
const HIDE_DELAY_NS: u64 = 20_000_000;
/// How long the app has to answer typed text before a scripted run ends.
const SETTLE_NS: u64 = 300_000_000;
/// Two taps on shift this close together turn on caps lock.
const DOUBLE_TAP_NS: u64 = 350_000_000;

/// `UIAccessibilityTraitKeyboardKey`.
const KEYBOARD_KEY_TRAIT: u64 = 1 << 5;

/// Whether a hardware keyboard is connected, and whether Toggle Software
/// Keyboard was chosen since.
static HARDWARE_CONNECTED: AtomicBool = AtomicBool::new(true);
static SOFTWARE_TOGGLED: AtomicBool = AtomicBool::new(false);
/// Whether the keyboard is on screen, for the preview's menus.
static VISIBLE: AtomicBool = AtomicBool::new(false);

/// The I/O ▸ Keyboard choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyboardSetting {
    /// Toggle Software Keyboard (⌘K): show the keyboard while a hardware
    /// keyboard is connected, or hide it while none is.
    ToggleSoftware,
    /// Show (`true`) or hide the software keyboard for text inputs.
    Software(bool),
    /// Connect Hardware Keyboard (⇧⌘K). Changing it clears the toggle.
    HardwareConnected(bool),
}

/// Applies a keyboard setting; the simulator picks it up on its next pass.
pub fn apply(setting: KeyboardSetting) {
    match setting {
        KeyboardSetting::ToggleSoftware => {
            SOFTWARE_TOGGLED.fetch_xor(true, Ordering::Relaxed);
        }
        KeyboardSetting::Software(show) => {
            let hardware = HARDWARE_CONNECTED.load(Ordering::Relaxed);
            SOFTWARE_TOGGLED.store(show == hardware, Ordering::Relaxed);
        }
        KeyboardSetting::HardwareConnected(connected) => {
            HARDWARE_CONNECTED.store(connected, Ordering::Relaxed);
            SOFTWARE_TOGGLED.store(false, Ordering::Relaxed);
        }
    }
}

pub fn hardware_connected() -> bool {
    HARDWARE_CONNECTED.load(Ordering::Relaxed)
}

/// Whether a focused text input gets the software keyboard.
pub fn software_wanted() -> bool {
    !HARDWARE_CONNECTED.load(Ordering::Relaxed) ^ SOFTWARE_TOGGLED.load(Ordering::Relaxed)
}

/// Whether the software keyboard is on screen.
pub fn visible() -> bool {
    VISIBLE.load(Ordering::Relaxed)
}

/// The keys on screen, for the control channel: each key's label, name,
/// frame, and center in screen points.
static VISIBLE_KEYS: std::sync::Mutex<Option<serde_json::Value>> = std::sync::Mutex::new(None);

pub fn visible_keys() -> Option<serde_json::Value> {
    VISIBLE_KEYS.lock().ok()?.clone()
}

fn publish(layout: Option<&Layout>) {
    VISIBLE.store(layout.is_some(), Ordering::Relaxed);
    if let Ok(mut keys) = VISIBLE_KEYS.lock() {
        *keys = layout.map(|layout| serde_json::Value::Array(layout.keys.iter().map(key_json).collect()));
    }
}

/// Reads `YCODE_SOFTWARE_KEYBOARD`: `on` shows the software keyboard for
/// text inputs, as with no hardware keyboard connected; `off` connects one.
/// Returns whether the variable was set.
pub fn apply_env() -> Result<bool, String> {
    match std::env::var("YCODE_SOFTWARE_KEYBOARD") {
        Err(_) => Ok(false),
        Ok(value) => {
            let show = match value.to_ascii_lowercase().as_str() {
                "on" | "1" | "true" | "yes" => true,
                "off" | "0" | "false" | "no" | "" => false,
                _ => return Err("YCODE_SOFTWARE_KEYBOARD must be on or off.".into()),
            };
            apply(KeyboardSetting::HardwareConnected(!show));
            Ok(true)
        }
    }
}

/// The `UITextInputTraits` that choose the keyboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Traits {
    /// `UIKeyboardType`.
    pub keyboard_type: u64,
    /// `UIReturnKeyType`.
    pub return_key: u64,
    /// `UITextAutocapitalizationType`: none, words, sentences, all characters.
    pub autocapitalization: u64,
    /// `UITextAutocorrectionType`: default, no, yes.
    pub autocorrection: u64,
    /// `hasText` when the input took the focus.
    pub has_text: bool,
}

impl Traits {
    /// The QuickType bar above the keys, which an iPhone leaves out when the
    /// input turns autocorrection off and for number pads. An iPad always
    /// has its shortcuts bar there.
    fn suggestions(self, profile: DeviceProfile) -> bool {
        is_ipad(profile) || (self.autocorrection != 1 && pad_kind(profile, self.keyboard_type).is_none())
    }

    /// The messages that read the traits from a responder; [`Self::read`]
    /// takes their answers.
    fn queries(responder: u64) -> Vec<Message> {
        let message = |selector: &'static [u8], want| Message {
            receiver: responder,
            selector: selector.into(),
            argument: None,
            want,
        };
        vec![
            message(b"insertText:", Want::Implements),
            message(b"keyboardType", Want::Word),
            message(b"returnKeyType", Want::Word),
            message(b"autocapitalizationType", Want::Word),
            message(b"autocorrectionType", Want::Word),
            message(b"hasText", Want::Word),
        ]
    }

    /// The traits of a text input, or `None` when the responder doesn't take
    /// text.
    fn read(answers: &[Answer]) -> Option<Self> {
        let word = |index: usize| match answers.get(index) {
            Some(Answer::Word(value)) => *value,
            _ => 0,
        };
        (word(0) != 0).then(|| Self {
            keyboard_type: word(1),
            return_key: word(2),
            autocapitalization: word(3),
            autocorrection: word(4),
            has_text: word(5) & 0xff != 0,
        })
    }
}

/// Number pads, by `UIKeyboardType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pad {
    Number,
    Decimal,
    Phone,
}

fn is_ipad(profile: DeviceProfile) -> bool {
    profile.idiom() == crate::simulator_device::IDIOM_PAD
}

/// The iPhone's number pads. An iPad shows its full keyboard on the numbers
/// plane instead.
fn pad_kind(profile: DeviceProfile, keyboard_type: u64) -> Option<Pad> {
    if is_ipad(profile) {
        return None;
    }
    match keyboard_type {
        4 | 11 => Some(Pad::Number),
        8 => Some(Pad::Decimal),
        5 => Some(Pad::Phone),
        _ => None,
    }
}

/// The keys shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Plane {
    Letters,
    Numbers,
    Symbols,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Shift {
    Off,
    /// For the next letter.
    Once,
    Locked,
}

/// What a key does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyAction {
    /// Types text; letters follow shift.
    Text(String),
    Space,
    Return,
    Delete,
    Shift,
    Plane(Plane),
    /// The iPad keyboard's dismiss key.
    Dismiss,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyStyle {
    /// A white key: letters, digits, space.
    Character,
    /// A darker key: shift, delete, plane switches.
    Function,
    /// The return key, accented for actions such as Done or Go.
    Accent,
}

/// One key, with its frame in screen points.
#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub action: KeyAction,
    pub label: String,
    /// The VoiceOver label.
    pub name: String,
    pub frame: [f64; 4],
    style: KeyStyle,
}

/// The keyboard's frame and keys, in screen points.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub frame: [f64; 4],
    /// The QuickType bar's frame, when shown.
    pub bar: Option<[f64; 4]>,
    pub keys: Vec<Key>,
}

impl Layout {
    /// The center of the key with this label or VoiceOver name, such as `q`,
    /// `Q`, `shift`, `delete`, `space`, `return`, `123`, or `@`.
    pub fn find(&self, name: &str) -> Option<[f64; 2]> {
        let lower = name.to_lowercase();
        self.keys
            .iter()
            .find(|key| key.label == name)
            .or_else(|| {
                self.keys.iter().find(|key| {
                    key.name.to_lowercase() == lower
                        || key.label.to_lowercase() == lower
                        || (lower == "return" && key.action == KeyAction::Return)
                })
            })
            .map(|key| {
                let [x, y, w, h] = key.frame;
                [x + w / 2.0, y + h / 2.0]
            })
    }

    fn key_at(&self, x: f64, y: f64) -> Option<usize> {
        // The nearest key, so the gaps between keys still type, as on iOS.
        let [_, top, _, _] = self.frame;
        let key_top = self.bar.map_or(top, |bar| bar[1] + bar[3]);
        if y < key_top {
            return None;
        }
        self.keys
            .iter()
            .enumerate()
            .map(|(index, key)| {
                let [kx, ky, kw, kh] = key.frame;
                let dx = (kx - x).max(x - (kx + kw)).max(0.0);
                let dy = (ky - y).max(y - (ky + kh)).max(0.0);
                (index, dx * dx + dy * dy)
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .filter(|(_, distance)| *distance < 30.0 * 30.0)
            .map(|(index, _)| index)
    }
}

/// The keyboard height in points for a device, measured in Apple's Simulator
/// on iOS 18.5 (Xcode 27.2): the whole keyboard, including the QuickType bar
/// when `suggestions` and the area along the home indicator.
pub fn height(profile: DeviceProfile, orientation: DeviceOrientation, pad: bool, suggestions: bool) -> f64 {
    use DeviceOrientation::{Landscape, Portrait};
    use DeviceProfile::*;
    let bar = if suggestions && !pad { 1.0 } else { 0.0 };
    match (profile, orientation) {
        (IphoneSe, Portrait) => if pad { 216.0 } else { 216.0 + 44.0 * bar },
        (IphoneSe, Landscape) => if pad { 162.0 } else { 162.0 + 38.0 * bar },
        (Iphone16Plus | Iphone16ProMax, Portrait) => if pad { 301.0 } else { 301.0 + 45.0 * bar },
        (_, Portrait) if profile.idiom() == crate::simulator_device::IDIOM_PHONE => {
            if pad { 291.0 } else { 291.0 + 45.0 * bar }
        }
        (_, Landscape) if profile.idiom() == crate::simulator_device::IDIOM_PHONE => {
            if pad { 181.0 } else { 181.0 + 38.0 * bar }
        }
        // An iPad keeps its shortcuts bar and full keyboard for every
        // keyboard type. Landscape was measured with a UIKit probe that
        // requires full screen and supports only landscape.
        (IpadAir11M3, Portrait) => 337.0,
        (IpadAir13M3, Portrait) => 403.0,
        (Ipad9thGeneration, Portrait) => 320.0,
        (_, Portrait) => 340.0,
        (IpadAir11M3, Landscape) => 422.0,
        (IpadAir13M3, Landscape) => 498.0,
        (Ipad9thGeneration, Landscape) => 408.0,
        (_, Landscape) => 428.0,
    }
}

/// Spacing for one device class, in points.
struct Metrics {
    /// Side margin and gap between keys.
    margin: f64,
    gap: f64,
    /// Space above the first row and below the last.
    top: f64,
    bottom: f64,
    /// Vertical gap between rows.
    row_gap: f64,
    /// The QuickType bar's height.
    bar: f64,
    /// The area below the keys, along the home indicator.
    footer: f64,
}

fn metrics(profile: DeviceProfile, orientation: DeviceOrientation, suggestions: bool) -> Metrics {
    let pad = profile.idiom() == crate::simulator_device::IDIOM_PAD;
    let landscape = orientation == DeviceOrientation::Landscape;
    let home_indicator = profile.has_home_indicator();
    let footer = match (pad, landscape, home_indicator) {
        (false, false, true) => 46.0,
        (false, true, true) => 21.0,
        (true, _, true) => 20.0,
        _ => 0.0,
    };
    let bar = if suggestions {
        match (pad, landscape) {
            (true, _) => 55.0,
            (false, true) => 38.0,
            (false, false) => if home_indicator { 45.0 } else { 44.0 },
        }
    } else {
        0.0
    };
    Metrics {
        margin: if pad { 6.0 } else { 3.0 },
        gap: if pad { 12.0 } else if landscape { 5.0 } else { 6.0 },
        top: if pad { 8.0 } else if landscape { 5.0 } else { 8.0 },
        bottom: if pad { 8.0 } else { 4.0 },
        row_gap: if pad { 10.0 } else if landscape { 6.0 } else { 11.0 },
        bar,
        footer,
    }
}

const ROW_1: &str = "qwertyuiop";
const ROW_2: &str = "asdfghjkl";
const ROW_3: &str = "zxcvbnm";
const NUMBERS_1: [&str; 10] = ["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];
const NUMBERS_2: [&str; 10] = ["-", "/", ":", ";", "(", ")", "$", "&", "@", "\""];
const SYMBOLS_1: [&str; 10] = ["[", "]", "{", "}", "#", "%", "^", "*", "+", "="];
const SYMBOLS_2: [&str; 10] = ["_", "\\", "|", "~", "<", ">", "€", "£", "¥", "•"];
const PUNCTUATION: [&str; 5] = [".", ",", "?", "!", "'"];

/// The return key's label for a `UIReturnKeyType`, and whether it is
/// accented.
fn return_label(return_key: u64) -> (&'static str, bool) {
    match return_key {
        1 => ("go", true),
        2 | 6 | 8 => ("search", true),
        3 => ("join", true),
        4 => ("next", false),
        5 => ("route", true),
        7 => ("send", true),
        9 => ("done", true),
        10 => ("emergency call", true),
        11 => ("continue", true),
        _ => ("return", false),
    }
}

/// What the keys of a plane type, letters in lower case.
fn plane_rows(plane: Plane) -> [Vec<String>; 3] {
    let strings = |items: &[&str]| items.iter().map(|item| (*item).to_owned()).collect::<Vec<_>>();
    let chars = |row: &str| row.chars().map(String::from).collect::<Vec<_>>();
    match plane {
        Plane::Letters => [chars(ROW_1), chars(ROW_2), chars(ROW_3)],
        Plane::Numbers => [strings(&NUMBERS_1), strings(&NUMBERS_2), strings(&PUNCTUATION)],
        Plane::Symbols => [strings(&SYMBOLS_1), strings(&SYMBOLS_2), strings(&PUNCTUATION)],
    }
}

fn key_name(text: &str) -> String {
    match text {
        "." => "period".into(),
        "," => "comma".into(),
        "'" => "apostrophe".into(),
        "\"" => "quote".into(),
        "-" => "hyphen".into(),
        "/" => "slash".into(),
        "@" => "at".into(),
        _ => text.into(),
    }
}

/// The keyboard for `traits` on a device: its frame and keys.
pub fn layout(
    profile: DeviceProfile,
    orientation: DeviceOrientation,
    traits: Traits,
    plane: Plane,
    upper: bool,
) -> Layout {
    let [width, screen_height] = orientation.logical_size(profile);
    let pad = pad_kind(profile, traits.keyboard_type);
    let suggestions = traits.suggestions(profile);
    let total = height(profile, orientation, pad.is_some(), suggestions);
    let frame = [0.0, screen_height - total, width, total];
    let m = metrics(profile, orientation, suggestions);
    let bar = suggestions.then(|| [0.0, frame[1], width, m.bar]);
    let keys_top = frame[1] + m.bar + m.top;
    let keys_bottom = frame[1] + total - m.footer - m.bottom;
    let mut keys = Vec::new();
    let mut push = |action: KeyAction, label: &str, name: &str, frame: [f64; 4], style: KeyStyle| {
        keys.push(Key { action, label: label.to_owned(), name: name.to_owned(), frame, style });
    };
    if let Some(pad) = pad {
        // Three columns and four rows, the bottom row with the extra key,
        // 0, and delete.
        let rows = 4.0;
        let row_height = (keys_bottom - keys_top + m.row_gap * 0.5) / rows;
        let key_height = row_height - m.row_gap * 0.5;
        let key_width = (width - 2.0 * m.margin - 2.0 * m.gap) / 3.0;
        let at = |column: f64, row: f64| {
            [m.margin + column * (key_width + m.gap), keys_top + row * row_height, key_width, key_height]
        };
        for (index, digit) in ["1", "2", "3", "4", "5", "6", "7", "8", "9"].iter().enumerate() {
            let (row, column) = (index / 3, index % 3);
            push(KeyAction::Text((*digit).into()), digit, digit, at(column as f64, row as f64), KeyStyle::Character);
        }
        match pad {
            Pad::Number => {}
            Pad::Decimal => push(KeyAction::Text(".".into()), ".", "period", at(0.0, 3.0), KeyStyle::Function),
            Pad::Phone => push(KeyAction::Text("+".into()), "+", "plus", at(0.0, 3.0), KeyStyle::Function),
        }
        push(KeyAction::Text("0".into()), "0", "0", at(1.0, 3.0), KeyStyle::Character);
        push(KeyAction::Delete, "", "delete", at(2.0, 3.0), KeyStyle::Function);
        return Layout { frame, bar, keys };
    }
    let rows = 4.0;
    let row_height = (keys_bottom - keys_top + m.row_gap) / rows;
    let key_height = row_height - m.row_gap;
    let row_y = |row: f64| keys_top + row * row_height;
    let is_pad = profile.idiom() == crate::simulator_device::IDIOM_PAD;
    let texts = plane_rows(plane);
    let letter = |text: &String| {
        if plane == Plane::Letters && upper { text.to_uppercase() } else { text.clone() }
    };
    let (return_text, accent) = return_label(traits.return_key);
    let return_style = if accent { KeyStyle::Accent } else { KeyStyle::Function };
    let switch_label = if plane == Plane::Letters { if is_pad { ".?123" } else { "123" } } else { "ABC" };
    let switch_target = if plane == Plane::Letters { Plane::Numbers } else { Plane::Letters };
    let switch_name = if plane == Plane::Letters { "more, numbers" } else { "more, letters" };
    if is_pad {
        // Eleven columns: the first row ends with delete, the second with
        // return, and the third has shift on both sides.
        let unit = (width - 2.0 * m.margin - 10.0 * m.gap) / 11.0;
        let x = |column: f64| m.margin + column * (unit + m.gap);
        let span = |columns: f64| columns * unit + (columns - 1.0) * m.gap;
        for (index, text) in texts[0].iter().enumerate() {
            let label = letter(text);
            push(KeyAction::Text(text.clone()), &label, &key_name(&label), [x(index as f64), row_y(0.0), unit, key_height], KeyStyle::Character);
        }
        push(KeyAction::Delete, "", "delete", [x(10.0), row_y(0.0), span(1.0), key_height], KeyStyle::Function);
        let second: Vec<&String> = texts[1].iter().take(9).collect();
        let offset = 0.5 * (unit + m.gap);
        for (index, text) in second.iter().enumerate() {
            let label = letter(text);
            push(KeyAction::Text((*text).clone()), &label, &key_name(&label), [offset + x(index as f64), row_y(1.0), unit, key_height], KeyStyle::Character);
        }
        let return_x = offset + x(9.0);
        push(KeyAction::Return, return_text, return_text, [return_x, row_y(1.0), width - m.margin - return_x, key_height], return_style);
        let (shift_action, shift_label, shift_name) = shift_key(plane);
        push(shift_action.clone(), shift_label, shift_name, [x(0.0), row_y(2.0), span(1.0), key_height], KeyStyle::Function);
        let third: Vec<String> = if plane == Plane::Letters {
            texts[2].iter().cloned().chain([",".to_owned(), ".".to_owned()]).collect()
        } else {
            texts[2].clone()
        };
        for (index, text) in third.iter().enumerate() {
            let label = letter(text);
            push(KeyAction::Text(text.clone()), &label, &key_name(&label), [x(index as f64 + 1.0), row_y(2.0), unit, key_height], KeyStyle::Character);
        }
        let right_shift_x = x(third.len() as f64 + 1.0);
        push(shift_action, shift_label, shift_name, [right_shift_x, row_y(2.0), width - m.margin - right_shift_x, key_height], KeyStyle::Function);
        let side = span(2.0);
        push(KeyAction::Plane(switch_target), switch_label, switch_name, [x(0.0), row_y(3.0), side, key_height], KeyStyle::Function);
        let space_x = x(2.0);
        let space_end = x(8.0) - m.gap;
        push(KeyAction::Space, "", "space", [space_x, row_y(3.0), space_end - space_x, key_height], KeyStyle::Character);
        push(KeyAction::Plane(switch_target), switch_label, switch_name, [x(8.0), row_y(3.0), side, key_height], KeyStyle::Function);
        let dismiss_x = x(10.0);
        push(KeyAction::Dismiss, "", "dismiss keyboard", [dismiss_x, row_y(3.0), width - m.margin - dismiss_x, key_height], KeyStyle::Function);
        return Layout { frame, bar, keys };
    }
    // iPhone: ten columns.
    let unit = (width - 2.0 * m.margin - 9.0 * m.gap) / 10.0;
    let x = |column: f64| m.margin + column * (unit + m.gap);
    for (index, text) in texts[0].iter().enumerate() {
        let label = letter(text);
        push(KeyAction::Text(text.clone()), &label, &key_name(&label), [x(index as f64), row_y(0.0), unit, key_height], KeyStyle::Character);
    }
    let second_offset = if texts[1].len() == 9 { 0.5 * (unit + m.gap) } else { 0.0 };
    for (index, text) in texts[1].iter().enumerate() {
        let label = letter(text);
        push(KeyAction::Text(text.clone()), &label, &key_name(&label), [second_offset + x(index as f64), row_y(1.0), unit, key_height], KeyStyle::Character);
    }
    // Shift and delete flank the third row.
    let side = (1.35 * unit).round();
    let (shift_action, shift_label, shift_name) = shift_key(plane);
    push(shift_action, shift_label, shift_name, [m.margin, row_y(2.0), side, key_height], KeyStyle::Function);
    push(KeyAction::Delete, "", "delete", [width - m.margin - side, row_y(2.0), side, key_height], KeyStyle::Function);
    let middle = texts[2].len() as f64;
    // Punctuation keys widen to fill the row, as on iOS.
    let inner_left = m.margin + side + 1.5 * m.gap;
    let inner_width = width - 2.0 * inner_left;
    let third_width = if plane == Plane::Letters {
        unit
    } else {
        (inner_width - (middle - 1.0) * m.gap) / middle
    };
    let third_start = (width - (middle * third_width + (middle - 1.0) * m.gap)) / 2.0;
    for (index, text) in texts[2].iter().enumerate() {
        let label = letter(text);
        let kx = third_start + index as f64 * (third_width + m.gap);
        push(KeyAction::Text(text.clone()), &label, &key_name(&label), [kx, row_y(2.0), third_width, key_height], KeyStyle::Character);
    }
    // The bottom row: plane switch, the email and URL keys, space, return.
    let side = (2.5 * unit + 1.5 * m.gap).round();
    let y = row_y(3.0);
    push(KeyAction::Plane(switch_target), switch_label, switch_name, [m.margin, y, side, key_height], KeyStyle::Function);
    let return_x = width - m.margin - side;
    push(KeyAction::Return, return_text, return_text, [return_x, y, side, key_height], return_style);
    let extras: &[&str] = match (traits.keyboard_type, plane) {
        (7, Plane::Letters) => &["@", "."],
        (3, Plane::Letters) => &["/", ".", ".com"],
        (10, Plane::Letters) => &["."],
        _ => &[],
    };
    let mut space_left = m.margin + side + m.gap;
    let mut space_right = return_x - m.gap;
    if traits.keyboard_type == 3 && plane == Plane::Letters {
        // The URL keyboard has no space bar.
        let count = extras.len() as f64;
        let each = (space_right - space_left - (count - 1.0) * m.gap) / count;
        for (index, text) in extras.iter().enumerate() {
            let kx = space_left + index as f64 * (each + m.gap);
            push(KeyAction::Text((*text).into()), text, &key_name(text), [kx, y, each, key_height], KeyStyle::Character);
        }
        return Layout { frame, bar, keys };
    }
    let extra_width = unit;
    for (index, text) in extras.iter().enumerate() {
        let kx = space_right - (extras.len() - index) as f64 * (extra_width + m.gap) + m.gap;
        push(KeyAction::Text((*text).into()), text, &key_name(text), [kx, y, extra_width, key_height], KeyStyle::Character);
    }
    space_right -= extras.len() as f64 * (extra_width + m.gap);
    space_left = space_left.min(space_right);
    push(KeyAction::Space, "space", "space", [space_left, y, space_right - space_left, key_height], KeyStyle::Character);
    Layout { frame, bar, keys }
}

fn shift_key(plane: Plane) -> (KeyAction, &'static str, &'static str) {
    match plane {
        Plane::Letters => (KeyAction::Shift, "", "shift"),
        Plane::Numbers => (KeyAction::Plane(Plane::Symbols), "#+=", "more, symbols"),
        Plane::Symbols => (KeyAction::Plane(Plane::Numbers), "123", "more, numbers"),
    }
}

/// What a key typed, for the simulator to send to the text input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Typed {
    /// `insertText:`.
    Insert(String),
    /// The return key: a newline, if `shouldChangeTextInRange:replacementText:`
    /// allows it (simulator_keyboard::ReturnKey).
    Return,
    /// `deleteBackward`.
    DeleteBackward,
    /// The iPad dismiss key: `resignFirstResponder`.
    Dismiss,
}

/// A touch's phase, as the keyboard sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchPhase {
    Began,
    Moved,
    Ended,
    Cancelled,
}

/// A UIKit keyboard notification to post now.
#[derive(Clone, Debug, PartialEq)]
pub struct Post {
    /// The notification's name, such as `UIKeyboardWillShowNotification`.
    pub name: &'static str,
    pub begin: [f64; 4],
    pub end: [f64; 4],
    /// Seconds: 0.25 for showing and hiding, 0 when the keyboard changes
    /// height for another text input.
    pub duration: f64,
}

impl Post {
    /// The userInfo entries: key, then value.
    pub fn user_info(&self) -> [(&'static str, UserInfoValue); 7] {
        let center = |[x, y, w, h]: [f64; 4]| [x + w / 2.0, y + h / 2.0];
        [
            ("UIKeyboardFrameBeginUserInfoKey", UserInfoValue::Rect(self.begin)),
            ("UIKeyboardFrameEndUserInfoKey", UserInfoValue::Rect(self.end)),
            ("UIKeyboardCenterBeginUserInfoKey", UserInfoValue::Point(center(self.begin))),
            ("UIKeyboardCenterEndUserInfoKey", UserInfoValue::Point(center(self.end))),
            ("UIKeyboardAnimationDurationUserInfoKey", UserInfoValue::Double(self.duration)),
            ("UIKeyboardAnimationCurveUserInfoKey", UserInfoValue::Integer(ANIMATION_CURVE)),
            ("UIKeyboardIsLocalUserInfoKey", UserInfoValue::Bool(true)),
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UserInfoValue {
    Rect([f64; 4]),
    Point([f64; 2]),
    Double(f64),
    Integer(i64),
    Bool(bool),
}

/// The keyboard sliding between two offsets below its resting place, in
/// points.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Slide {
    start: u64,
    from: f64,
    to: f64,
}

/// A question to the app: the messages that read a responder's traits, and
/// where the answers go.
pub struct Query {
    pub messages: Vec<Message>,
    pub reply: mpsc::Sender<Vec<Answer>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Input {
    object: u64,
    traits: Traits,
}

/// The keyboard's state in one running app.
pub struct SoftKeyboard {
    profile: DeviceProfile,
    orientation: DeviceOrientation,
    /// The first responder last seen.
    responder: Option<u64>,
    query: Option<(u64, mpsc::Receiver<Vec<Answer>>)>,
    /// The focused text input.
    input: Option<Input>,
    hide_at: Option<u64>,
    /// After text goes to the app, when it has had time to answer, for
    /// example by moving the focus after return.
    settle_at: Option<u64>,
    wanted: bool,
    /// The layout on screen.
    shown: Option<Layout>,
    plane: Plane,
    shift: Shift,
    last_shift_tap: Option<u64>,
    /// What was typed last, for capitalizing the next sentence.
    last_typed: Option<char>,
    /// A touch the keyboard owns, with the key under it.
    touch: Option<Option<usize>>,
    posts: VecDeque<(u64, Post)>,
    /// The slide in progress, and the layout sliding out while hiding.
    slide: Option<Slide>,
    leaving: Option<Layout>,
    /// The time of the last step, for drawing the slide.
    clock: u64,
    /// When to draw the next frame of the slide.
    next_slide_frame: u64,
    /// The drawing changed since the last frame.
    redraw: bool,
    cache: Option<(CacheKey, Pixmap)>,
}

#[derive(Clone, Debug, PartialEq)]
struct CacheKey {
    width: u32,
    height: u32,
    dark: bool,
    pressed: Option<usize>,
    layout: Layout,
    shift: Shift,
}

impl SoftKeyboard {
    pub fn new(profile: DeviceProfile) -> Self {
        publish(None);
        Self {
            profile,
            orientation: DeviceOrientation::Portrait,
            responder: None,
            query: None,
            input: None,
            hide_at: None,
            settle_at: None,
            wanted: software_wanted(),
            shown: None,
            plane: Plane::Letters,
            shift: Shift::Off,
            last_shift_tap: None,
            last_typed: None,
            touch: None,
            posts: VecDeque::new(),
            slide: None,
            leaving: None,
            clock: 0,
            next_slide_frame: 0,
            redraw: false,
            cache: None,
        }
    }

    /// Follows the first responder, the orientation, and the settings.
    /// Returns a query to send when a new responder needs its traits read.
    pub fn step(&mut self, first_responder: Option<u64>, orientation: DeviceOrientation, now: u64) -> Option<Query> {
        let mut query = None;
        self.clock = now;
        if let Some(slide) = self.slide {
            if now >= slide.start + SLIDE_NS {
                // The slide is over: draw the keyboard where it rests.
                self.slide = None;
                self.leaving = None;
                self.redraw = true;
            } else if now >= self.next_slide_frame {
                self.next_slide_frame = now + SLIDE_FRAME_NS;
                self.redraw = true;
            }
        }
        // The traits are read only while the keyboard may show, so apps with
        // a hardware keyboard connected see no extra messages or delays.
        let wanted = software_wanted();
        let ask = wanted && self.input.is_none() && self.query.is_none() && first_responder.is_some();
        if first_responder != self.responder || (ask && wanted != self.wanted) {
            self.responder = first_responder;
            self.query = None;
            match first_responder {
                Some(object) if wanted => {
                    let (reply, answers) = mpsc::channel();
                    self.query = Some((object, answers));
                    query = Some(Query { messages: Traits::queries(object), reply });
                }
                None if self.input.is_some() => self.hide_at = Some(now + HIDE_DELAY_NS),
                Some(_) => self.input = None,
                None => {}
            }
        }
        if let Some((object, answers)) = &self.query
            && let Ok(answers) = answers.try_recv()
        {
            let object = *object;
            self.query = None;
            self.hide_at = None;
            let previous = self.input.map(|input| input.object);
            self.input = Traits::read(&answers).map(|traits| Input { object, traits });
            if let Some(input) = self.input {
                self.reset_keys(input.traits);
            }
            let switched = previous.is_some_and(|previous| previous != object) && self.input.is_some();
            self.update_for(now, switched);
        }
        if self.hide_at.is_some_and(|at| at <= now) {
            self.hide_at = None;
            self.input = None;
            self.update(now);
        }
        if self.settle_at.is_some_and(|at| at <= now) {
            // Draw again, so a scripted run sees the app's answer.
            self.settle_at = None;
            self.redraw = true;
        }
        if orientation != self.orientation || wanted != self.wanted {
            self.orientation = orientation;
            self.wanted = wanted;
            self.update(now);
        }
        query
    }

    fn reset_keys(&mut self, traits: Traits) {
        // Numbers and punctuation, and on an iPad the number pad types.
        let numbers = traits.keyboard_type == 2 || (is_ipad(self.profile) && matches!(traits.keyboard_type, 4 | 5 | 8 | 11));
        self.plane = if numbers { Plane::Numbers } else { Plane::Letters };
        self.shift = match traits.autocapitalization {
            3 => Shift::Locked,
            1 | 2 if !traits.has_text => Shift::Once,
            _ => Shift::Off,
        };
        self.last_typed = None;
        self.redraw = true;
    }

    /// Shows, moves, or hides the keyboard to match the focused input.
    fn update(&mut self, now: u64) {
        self.update_for(now, false);
    }

    /// The keyboard's offset below its resting place, in points, while it
    /// slides: the critically damped form of UIKit's keyboard spring (the
    /// curve Flutter's engine also computes for it), which matches the
    /// positions a view animated with curve 7 takes in Apple's Simulator.
    fn offset(&self, now: u64) -> f64 {
        let Some(slide) = self.slide else {
            return 0.0;
        };
        let elapsed = now.saturating_sub(slide.start);
        if elapsed >= SLIDE_NS {
            return slide.to;
        }
        let omega = (1000.0_f64 / 3.0).sqrt();
        let t = elapsed as f64 / 1e9;
        slide.to + (slide.from - slide.to) * (-omega * t).exp() * (1.0 + omega * t)
    }

    /// Starts a slide from where the keyboard is now.
    fn slide_to(&mut self, now: u64, from: f64, to: f64) {
        self.slide = Some(Slide { start: now, from, to });
        self.next_slide_frame = now;
    }

    /// Like [`Self::update`]; `switched` when the focus moved from one text
    /// input to another.
    fn update_for(&mut self, now: u64, switched: bool) {
        let target = self
            .input
            .filter(|_| self.wanted)
            .map(|input| layout(self.profile, self.orientation, input.traits, self.plane, self.upper()));
        let [width, height] = self.orientation.logical_size(self.profile);
        match (self.shown.take(), target) {
            (None, None) => {}
            (None, Some(layout)) => {
                // It rises from below the screen, or from where it is while
                // still sliding out.
                let begin = [0.0, height, width, 0.0];
                self.animate(now, "Show", begin, layout.frame);
                let from = match self.leaving.take() {
                    Some(leaving) if leaving.frame[3] == layout.frame[3] => self.offset(now),
                    _ => layout.frame[3],
                };
                self.slide_to(now, from, 0.0);
                self.shown = Some(layout);
            }
            (Some(old), None) => {
                let [x, _, w, h] = old.frame;
                self.animate(now, "Hide", old.frame, [x, height, w, h]);
                self.touch = None;
                self.slide_to(now, self.offset(now), h);
                self.leaving = Some(old);
            }
            (Some(old), Some(layout)) => {
                // When the focus moves to another text input, Apple's
                // Simulator posts the Show notifications at once, with a
                // duration of 0: for a keyboard of another height, the change
                // and then a second set with the new frame as both begin and
                // end; for one of the same height, that set alone.
                if old.frame != layout.frame {
                    self.animate_with(now, "Show", old.frame, layout.frame, 0);
                    if switched {
                        self.animate_with(now + SECOND_SET_NS, "Show", layout.frame, layout.frame, 0);
                    }
                } else if switched {
                    self.animate_with(now, "Show", layout.frame, layout.frame, 0);
                }
                self.shown = Some(layout);
            }
        }
        publish(self.shown.as_ref());
        self.redraw = true;
    }

    /// Posts a slide's notifications, with the reported duration of 0.25 s;
    /// the Did ones come when the slide ends.
    fn animate(&mut self, now: u64, kind: &'static str, begin: [f64; 4], end: [f64; 4]) {
        self.animate_with(now, kind, begin, end, ANIMATION_NS);
    }

    fn animate_with(&mut self, now: u64, kind: &'static str, begin: [f64; 4], end: [f64; 4], length: u64) {
        let duration = length as f64 / 1e9;
        let length = if length == 0 { 0 } else { SLIDE_NS };
        let (will, did) = if kind == "Show" {
            ("UIKeyboardWillShowNotification", "UIKeyboardDidShowNotification")
        } else {
            ("UIKeyboardWillHideNotification", "UIKeyboardDidHideNotification")
        };
        // A later change replaces Did notifications still waiting, except
        // those of a change posted together at the same time.
        self.posts.retain(|&(at, ref post)| post.name.contains("Will") || at <= now);
        for (at, name) in [
            (now, "UIKeyboardWillChangeFrameNotification"),
            (now, will),
            (now + length, "UIKeyboardDidChangeFrameNotification"),
            (now + length, did),
        ] {
            self.posts.push_back((at, Post { name, begin, end, duration }));
        }
    }

    fn upper(&self) -> bool {
        self.shift != Shift::Off
    }

    /// The next notification to post, once it is due.
    pub fn next_post(&mut self, now: u64) -> Option<Post> {
        if self.posts.front().is_some_and(|(at, _)| *at <= now) {
            self.posts.pop_front().map(|(_, post)| post)
        } else {
            None
        }
    }

    /// When the keyboard next needs the main thread.
    pub fn next_deadline(&self) -> Option<u64> {
        let slide = self.slide.map(|slide| self.next_slide_frame.min(slide.start + SLIDE_NS));
        self.posts
            .iter()
            .map(|(at, _)| *at)
            .min()
            .into_iter()
            .chain(self.hide_at)
            .chain(self.settle_at)
            .chain(slide)
            .min()
    }

    pub fn has_work(&self, now: u64) -> bool {
        self.next_deadline().is_some_and(|at| at <= now) || software_wanted() != self.wanted
    }

    /// Text from a key, or the end of a touch, went to the app.
    pub fn sent(&mut self, now: u64) {
        self.settle_at = Some(now + SETTLE_NS);
    }

    /// Nothing is waiting: no question to the app and no notification.
    pub fn idle(&self) -> bool {
        self.posts.is_empty()
            && self.query.is_none()
            && self.hide_at.is_none()
            && self.settle_at.is_none()
            && self.slide.is_none()
    }

    /// A question to the app is still out, so touches should wait for its
    /// answer.
    pub fn deciding(&self) -> bool {
        self.query.is_some()
    }

    /// The focused text input.
    pub fn input(&self) -> Option<u64> {
        self.input.map(|input| input.object)
    }

    pub fn layout(&self) -> Option<&Layout> {
        self.shown.as_ref()
    }

    /// Whether the keyboard is on screen, also while it slides out.
    pub fn drawn(&self) -> bool {
        self.shown.is_some() || self.leaving.is_some()
    }

    /// Whether the drawing changed since the last call.
    pub fn take_redraw(&mut self) -> bool {
        std::mem::take(&mut self.redraw)
    }

    /// A touch at `x`, `y` in screen points. Returns `None` when the touch
    /// belongs to the app, else what the keyboard typed.
    pub fn touch(&mut self, phase: TouchPhase, x: f64, y: f64, now: u64) -> Option<Vec<Typed>> {
        let layout = self.shown.as_ref()?;
        match phase {
            TouchPhase::Began => {
                let [_, top, _, _] = layout.frame;
                if y < top || self.touch.is_some() {
                    return None;
                }
                self.touch = Some(layout.key_at(x, y));
                self.redraw = true;
                Some(Vec::new())
            }
            TouchPhase::Moved => {
                self.touch.as_ref()?;
                let key = layout.key_at(x, y);
                if self.touch != Some(key) {
                    self.touch = Some(key);
                    self.redraw = true;
                }
                Some(Vec::new())
            }
            TouchPhase::Cancelled => {
                self.touch.take()?;
                self.redraw = true;
                Some(Vec::new())
            }
            TouchPhase::Ended => {
                self.touch.take()?;
                self.redraw = true;
                let key = layout.key_at(x, y).map(|index| layout.keys[index].action.clone());
                Some(key.map_or_else(Vec::new, |action| self.press(action, now)))
            }
        }
    }

    /// Types a key, as tapping it does.
    fn press(&mut self, action: KeyAction, now: u64) -> Vec<Typed> {
        let traits = self.input.map(|input| input.traits).unwrap_or_default();
        let mut relayout = false;
        let typed = match action {
            KeyAction::Text(text) => {
                let text = if self.plane == Plane::Letters && self.upper() { text.to_uppercase() } else { text };
                if self.shift == Shift::Once {
                    self.shift = Shift::Off;
                    relayout = true;
                }
                // An apostrophe goes back to the letters, as on iOS.
                if self.plane != Plane::Letters && text == "'" {
                    self.plane = Plane::Letters;
                    relayout = true;
                }
                self.last_typed = text.chars().last();
                vec![Typed::Insert(text)]
            }
            KeyAction::Space => {
                if self.plane != Plane::Letters && traits.keyboard_type != 2 {
                    self.plane = Plane::Letters;
                    relayout = true;
                }
                let sentence_end = matches!(self.last_typed, Some('.' | '!' | '?'));
                if self.shift == Shift::Off
                    && (traits.autocapitalization == 1 || (traits.autocapitalization == 2 && sentence_end))
                {
                    self.shift = Shift::Once;
                    relayout = true;
                }
                self.last_typed = Some(' ');
                vec![Typed::Insert(" ".into())]
            }
            KeyAction::Return => {
                self.last_typed = Some('\n');
                vec![Typed::Return]
            }
            KeyAction::Delete => vec![Typed::DeleteBackward],
            KeyAction::Shift => {
                self.shift = match self.shift {
                    Shift::Locked => Shift::Off,
                    _ if self.last_shift_tap.is_some_and(|at| now.saturating_sub(at) < DOUBLE_TAP_NS) => {
                        Shift::Locked
                    }
                    Shift::Off => Shift::Once,
                    Shift::Once => Shift::Off,
                };
                self.last_shift_tap = Some(now);
                relayout = true;
                Vec::new()
            }
            KeyAction::Plane(plane) => {
                self.plane = plane;
                relayout = true;
                Vec::new()
            }
            KeyAction::Dismiss => vec![Typed::Dismiss],
        };
        if relayout && let Some(input) = self.input {
            self.shown = Some(layout(self.profile, self.orientation, input.traits, self.plane, self.upper()));
            publish(self.shown.as_ref());
        }
        typed
    }

    /// Draws the keyboard over a frame of the app.
    pub fn overlay(&mut self, frame: &mut RenderedFrame, dark: bool) {
        let offset = self.offset(self.clock);
        let Some(layout) = self.shown.as_ref().or(self.leaving.as_ref()) else {
            return;
        };
        let logical = DeviceOrientation::from_frame(frame).logical_size(self.profile);
        if (logical[0] - layout.frame[2]).abs() > 0.5 {
            // A frame from before a rotation.
            return;
        }
        let scale = f64::from(frame.width) / logical[0];
        let top = ((layout.frame[1] * scale).floor().max(0.0) as u32).min(frame.height);
        let height = frame.height - top;
        if height == 0 {
            return;
        }
        let key = CacheKey {
            width: frame.width,
            height,
            dark,
            pressed: self.touch.flatten(),
            layout: layout.clone(),
            shift: self.shift,
        };
        if self.cache.as_ref().is_none_or(|(cached, _)| *cached != key) {
            let Some(pixmap) = render(&key, top as f64 / scale, scale) else {
                return;
            };
            self.cache = Some((key, pixmap));
        }
        let Some((_, pixmap)) = &self.cache else {
            return;
        };
        // While sliding, the keyboard is drawn lower, cut off by the bottom
        // of the screen.
        let shift = (offset * scale).round().max(0.0) as usize;
        let width = frame.width as usize;
        for (row, source) in pixmap.data().chunks_exact(width * 4).enumerate() {
            let start = (top as usize + shift + row) * width * 4;
            let Some(target) = frame.pixels.get_mut(start..start + width * 4) else {
                break;
            };
            for (out, pixel) in target.as_chunks_mut::<4>().0.iter_mut().zip(source.as_chunks::<4>().0) {
                // Premultiplied source over the opaque frame.
                let alpha = u16::from(pixel[3]);
                for channel in 0..3 {
                    out[channel] = (u16::from(pixel[channel])
                        + (u16::from(out[channel]) * (255 - alpha) + 127) / 255)
                        .min(255) as u8;
                }
                out[3] = 255;
            }
        }
    }

    /// The keys as accessibility elements, in a group for the keyboard.
    pub fn accessibility_node(&self) -> Option<RawNode> {
        let layout = self.shown.as_ref()?;
        let children = layout
            .keys
            .iter()
            .map(|key| RawNode {
                is_element: true,
                label: Some(if self.plane == Plane::Letters && key.label.chars().count() == 1 {
                    key.label.clone()
                } else {
                    key.name.clone()
                }),
                traits: KEYBOARD_KEY_TRAIT
                    | if key.action == KeyAction::Shift && self.shift != Shift::Off { 1 << 3 } else { 0 },
                frame: key.frame,
                ..RawNode::default()
            })
            .collect();
        Some(RawNode {
            label: Some("Keyboard".into()),
            identifier: Some("ycode.software-keyboard".into()),
            frame: layout.frame,
            children,
            ..RawNode::default()
        })
    }
}

/// Colors, as RGBA.
struct Palette {
    background: [u8; 4],
    character: [u8; 4],
    function: [u8; 4],
    accent: [u8; 4],
    shadow: [u8; 4],
    text: [u8; 4],
    accent_text: [u8; 4],
    separator: [u8; 4],
}

fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            background: [36, 36, 38, 255],
            character: [104, 104, 108, 255],
            function: [66, 66, 70, 255],
            accent: [10, 120, 245, 255],
            shadow: [0, 0, 0, 140],
            text: [255, 255, 255, 255],
            accent_text: [255, 255, 255, 255],
            separator: [80, 80, 84, 255],
        }
    } else {
        Palette {
            background: [208, 211, 218, 255],
            character: [253, 253, 254, 255],
            function: [170, 176, 188, 255],
            accent: [10, 120, 245, 255],
            shadow: [128, 131, 140, 255],
            text: [0, 0, 0, 255],
            accent_text: [255, 255, 255, 255],
            separator: [182, 186, 194, 255],
        }
    }
}

fn rect(frame: [f64; 4], top: f64, scale: f64) -> Rect {
    let [x, y, w, h] = frame.map(|value| value * scale);
    let top = top * scale;
    Rect::from_min_max(pos2(x as f32, (y - top) as f32), pos2((x + w) as f32, (y + h - top) as f32))
}

/// Draws the keyboard into a pixmap covering the frame from `top` (in
/// points) down.
fn render(key: &CacheKey, top: f64, scale: f64) -> Option<Pixmap> {
    let colors = palette(key.dark);
    let mut pixmap = Pixmap::new(key.width, key.height)?;
    let s = scale as f32;
    let [bg_r, bg_g, bg_b, bg_a] = colors.background;
    pixmap.fill(tiny_skia::Color::from_rgba8(bg_r, bg_g, bg_b, bg_a));
    let layout = &key.layout;
    if let Some(bar) = layout.bar {
        // The QuickType bar: three empty suggestion slots.
        let area = rect(bar, top, scale);
        for third in [1.0, 2.0] {
            let x = area.min.x + area.width() * third / 3.0;
            let line = Rect::from_min_max(
                pos2(x - 0.5 * s, area.min.y + area.height() * 0.3),
                pos2(x + 0.5 * s, area.max.y - area.height() * 0.3),
            );
            if let Some(path) = round_rect_path(line, 0.5 * s) {
                fill(&mut pixmap, &path, colors.separator, FillRule::Winding, Transform::identity());
            }
        }
    }
    let m = metrics_for(layout);
    let corner = m.0 * s;
    for (index, k) in layout.keys.iter().enumerate() {
        let pressed = key.pressed == Some(index);
        let shift_on = k.action == KeyAction::Shift && key.shift != Shift::Off;
        let fill_color = match (k.style, pressed || shift_on) {
            (KeyStyle::Character, false) => colors.character,
            (KeyStyle::Character, true) => colors.function,
            (KeyStyle::Function, false) => colors.function,
            (KeyStyle::Function, true) => colors.character,
            (KeyStyle::Accent, false) => colors.accent,
            (KeyStyle::Accent, true) => colors.function,
        };
        let area = rect(k.frame, top, scale);
        if let Some(shadow) = round_rect_path(area.translate(eframe::egui::vec2(0.0, s)), corner) {
            fill(&mut pixmap, &shadow, colors.shadow, FillRule::Winding, Transform::identity());
        }
        if let Some(path) = round_rect_path(area, corner) {
            fill(&mut pixmap, &path, fill_color, FillRule::Winding, Transform::identity());
        }
        let ink = if k.style == KeyStyle::Accent && !pressed { colors.accent_text } else { colors.text };
        let center = area.center();
        match k.action {
            KeyAction::Shift => draw_shift(&mut pixmap, center, area.height() * 0.42, ink, key.shift),
            KeyAction::Delete => draw_delete(&mut pixmap, center, area.height() * 0.4, ink),
            KeyAction::Dismiss => draw_dismiss(&mut pixmap, center, area.height() * 0.4, ink),
            _ => {
                let single = k.label.chars().count() == 1;
                let size = if single { m.1 } else { m.2 } * s;
                fill_text(&mut pixmap, &k.label, center, TextAlign::Center, size, ink, Transform::identity());
            }
        }
    }
    Some(pixmap)
}

/// Corner radius, letter size, and label size for a layout's device class.
fn metrics_for(layout: &Layout) -> (f32, f32, f32) {
    let pad = layout.frame[2] >= 700.0 && layout.keys.iter().any(|key| key.action == KeyAction::Dismiss);
    let short = layout.keys.first().is_some_and(|key| key.frame[3] < 36.0);
    match (pad, short) {
        (true, _) => (7.0, 24.0, 18.0),
        (false, true) => (5.0, 20.0, 15.0),
        (false, false) => (5.0, 23.0, 16.0),
    }
}

fn path(points: &[(f32, f32)]) -> Option<Path> {
    let mut builder = PathBuilder::new();
    let (first, rest) = points.split_first()?;
    builder.move_to(first.0, first.1);
    for point in rest {
        builder.line_to(point.0, point.1);
    }
    builder.close();
    builder.finish()
}

fn stroke_path(pixmap: &mut Pixmap, path: &Path, color: [u8; 4], width: f32) {
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(color[0], color[1], color[2], color[3]);
    paint.anti_alias = true;
    let stroke = tiny_skia::Stroke { width, line_join: tiny_skia::LineJoin::Round, ..Default::default() };
    pixmap.stroke_path(path, &paint, &stroke, Transform::identity(), None);
}

/// An upward arrow: outlined when off, filled for one capital, and filled
/// with a bar beneath for caps lock.
fn draw_shift(pixmap: &mut Pixmap, center: eframe::egui::Pos2, size: f32, ink: [u8; 4], shift: Shift) {
    let (cx, cy) = (center.x, center.y - size * 0.1);
    let half = size * 0.55;
    let stem = size * 0.25;
    let points = [
        (cx, cy - size * 0.55),
        (cx + half, cy + size * 0.02),
        (cx + stem, cy + size * 0.02),
        (cx + stem, cy + size * 0.4),
        (cx - stem, cy + size * 0.4),
        (cx - stem, cy + size * 0.02),
        (cx - half, cy + size * 0.02),
    ];
    let Some(arrow) = path(&points) else {
        return;
    };
    if shift == Shift::Off {
        stroke_path(pixmap, &arrow, ink, (size * 0.09).max(1.0));
    } else {
        fill(pixmap, &arrow, ink, FillRule::Winding, Transform::identity());
    }
    if shift == Shift::Locked
        && let Some(bar) = round_rect_path(
            Rect::from_min_max(pos2(cx - stem, cy + size * 0.52), pos2(cx + stem, cy + size * 0.64)),
            size * 0.03,
        )
    {
        fill(pixmap, &bar, ink, FillRule::Winding, Transform::identity());
    }
}

/// A tag pointing left with a cross in it.
fn draw_delete(pixmap: &mut Pixmap, center: eframe::egui::Pos2, size: f32, ink: [u8; 4]) {
    let (cx, cy) = (center.x + size * 0.1, center.y);
    let (w, h) = (size * 0.75, size * 0.48);
    let points = [
        (cx - w - h * 0.75, cy),
        (cx - w, cy - h),
        (cx + w, cy - h),
        (cx + w, cy + h),
        (cx - w, cy + h),
    ];
    let line = (size * 0.09).max(1.0);
    if let Some(tag) = path(&points) {
        stroke_path(pixmap, &tag, ink, line);
    }
    let cross = h * 0.45;
    let mut builder = PathBuilder::new();
    builder.move_to(cx - cross, cy - cross);
    builder.line_to(cx + cross, cy + cross);
    builder.move_to(cx + cross, cy - cross);
    builder.line_to(cx - cross, cy + cross);
    if let Some(cross) = builder.finish() {
        stroke_path(pixmap, &cross, ink, line);
    }
}

/// A small keyboard outline over a downward chevron.
fn draw_dismiss(pixmap: &mut Pixmap, center: eframe::egui::Pos2, size: f32, ink: [u8; 4]) {
    let (cx, cy) = (center.x, center.y - size * 0.2);
    let line = (size * 0.08).max(1.0);
    if let Some(body) = round_rect_path(
        Rect::from_min_max(pos2(cx - size * 0.8, cy - size * 0.45), pos2(cx + size * 0.8, cy + size * 0.45)),
        size * 0.12,
    ) {
        stroke_path(pixmap, &body, ink, line);
    }
    let mut builder = PathBuilder::new();
    builder.move_to(cx - size * 0.3, cy + size * 0.7);
    builder.line_to(cx, cy + size * 0.95);
    builder.line_to(cx + size * 0.3, cy + size * 0.7);
    if let Some(chevron) = builder.finish() {
        stroke_path(pixmap, &chevron, ink, line);
    }
}

/// The keyboard's layouts for a device as JSON, for scripts and agents that
/// tap keys: the frame and every key of each plane, in screen points.
fn key_json(key: &Key) -> serde_json::Value {
    let [x, y, w, h] = key.frame;
    serde_json::json!({
        "label": key.label,
        "name": key.name,
        "action": match &key.action {
            KeyAction::Text(text) => format!("text:{text}"),
            KeyAction::Space => "space".into(),
            KeyAction::Return => "return".into(),
            KeyAction::Delete => "delete".into(),
            KeyAction::Shift => "shift".into(),
            KeyAction::Plane(plane) => format!("plane:{}", plane_name(*plane)),
            KeyAction::Dismiss => "dismiss".into(),
        },
        "frame": [x, y, w, h],
        "center": [x + w / 2.0, y + h / 2.0],
    })
}

pub fn layout_json(profile: DeviceProfile, orientation: DeviceOrientation, traits: Traits) -> serde_json::Value {
    let plane_json = |plane: Plane, upper: bool| {
        let layout = layout(profile, orientation, traits, plane, upper);
        let keys: Vec<_> = layout
            .keys
            .iter()
            .map(key_json)
            .collect();
        (layout.frame, layout.bar, keys)
    };
    let (frame, bar, letters) = plane_json(Plane::Letters, false);
    let mut planes = serde_json::Map::new();
    planes.insert("letters".into(), letters.into());
    if pad_kind(profile, traits.keyboard_type).is_none() {
        planes.insert("numbers".into(), plane_json(Plane::Numbers, false).2.into());
        planes.insert("symbols".into(), plane_json(Plane::Symbols, false).2.into());
    }
    serde_json::json!({
        "device": profile.option(),
        "orientation": if orientation == DeviceOrientation::Landscape { "landscape" } else { "portrait" },
        "frame": frame,
        "suggestions_bar": bar,
        "planes": planes,
    })
}

fn plane_name(plane: Plane) -> &'static str {
    match plane {
        Plane::Letters => "letters",
        Plane::Numbers => "numbers",
        Plane::Symbols => "symbols",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use DeviceOrientation::{Landscape, Portrait};

    fn traits() -> Traits {
        Traits { return_key: 9, ..Traits::default() }
    }

    fn find<'a>(layout: &'a Layout, label: &str) -> &'a Key {
        layout.keys.iter().find(|key| key.label == label || key.name == label).unwrap()
    }

    #[test]
    fn keys_fit_inside_the_keyboard_without_overlapping() {
        for profile in DeviceProfile::ALL {
            for orientation in [Portrait, Landscape] {
                for keyboard_type in [0, 2, 3, 4, 5, 7, 8] {
                    for plane in [Plane::Letters, Plane::Numbers, Plane::Symbols] {
                        let traits = Traits { keyboard_type, ..traits() };
                        let layout = layout(profile, orientation, traits, plane, false);
                        let [fx, fy, fw, fh] = layout.frame;
                        let [width, height] = orientation.logical_size(profile);
                        assert_eq!((fx, fw, fy + fh), (0.0, width, height));
                        for key in &layout.keys {
                            let [x, y, w, h] = key.frame;
                            assert!(w > 10.0 && h > 20.0, "{profile:?} {orientation:?} {key:?}");
                            assert!(x >= 0.0 && x + w <= width + 0.01, "{profile:?} {key:?}");
                            assert!(y >= fy && y + h <= height, "{profile:?} {orientation:?} {key:?}");
                        }
                        for (i, a) in layout.keys.iter().enumerate() {
                            for b in &layout.keys[i + 1..] {
                                let overlap_x = a.frame[0] < b.frame[0] + b.frame[2] - 0.01
                                    && b.frame[0] < a.frame[0] + a.frame[2] - 0.01;
                                let overlap_y = a.frame[1] < b.frame[1] + b.frame[3] - 0.01
                                    && b.frame[1] < a.frame[1] + a.frame[3] - 0.01;
                                assert!(!(overlap_x && overlap_y), "{profile:?} {orientation:?} {a:?} {b:?}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn heights_follow_the_device_and_the_suggestions_bar() {
        assert_eq!(height(DeviceProfile::Iphone16, Portrait, false, true), 336.0);
        assert_eq!(height(DeviceProfile::Iphone16, Portrait, false, false), 291.0);
        assert_eq!(height(DeviceProfile::Iphone16, Landscape, false, true), 219.0);
        assert_eq!(height(DeviceProfile::Iphone16, Landscape, true, false), 181.0);
        assert_eq!(height(DeviceProfile::Iphone16ProMax, Portrait, false, true), 346.0);
        assert_eq!(height(DeviceProfile::IphoneSe, Portrait, false, true), 260.0);
        assert_eq!(height(DeviceProfile::IphoneSe, Landscape, true, false), 162.0);
        assert_eq!(height(DeviceProfile::IpadAir13M3, Portrait, false, true), 403.0);
        assert_eq!(height(DeviceProfile::IpadAir13M3, Landscape, false, true), 498.0);
        assert_eq!(height(DeviceProfile::IpadPro11M4, Landscape, false, true), 428.0);
        assert_eq!(height(DeviceProfile::Ipad9thGeneration, Landscape, false, true), 408.0);
        // The layout's bar and keys fill the measured height.
        let shown = layout(DeviceProfile::Iphone16, Portrait, traits(), Plane::Letters, false);
        assert_eq!(shown.frame, [0.0, 852.0 - 336.0, 393.0, 336.0]);
        assert_eq!(shown.bar.map(|bar| bar[3]), Some(45.0));
        // An iPad shows its full keyboard, on the numbers plane, for a number pad.
        let number = Traits { keyboard_type: 4, ..traits() };
        let ipad = layout(DeviceProfile::IpadPro11M4, Portrait, number, Plane::Numbers, false);
        assert_eq!(ipad.frame[3], 340.0);
        assert!(ipad.keys.len() > 20);
        assert!(!number.suggestions(DeviceProfile::Iphone16));
        assert!(number.suggestions(DeviceProfile::IpadPro11M4));
        let plain = Traits { autocorrection: 1, ..traits() };
        assert!(!plain.suggestions(DeviceProfile::Iphone16));
    }

    #[test]
    fn keyboard_types_choose_the_plane_and_extra_keys() {
        let email = layout(DeviceProfile::StandardPhone, Portrait, Traits { keyboard_type: 7, ..traits() }, Plane::Letters, false);
        assert!(email.keys.iter().any(|key| key.label == "@"));
        let url = layout(DeviceProfile::StandardPhone, Portrait, Traits { keyboard_type: 3, ..traits() }, Plane::Letters, false);
        assert!(url.keys.iter().any(|key| key.label == ".com"));
        assert!(!url.keys.iter().any(|key| key.action == KeyAction::Space));
        let pad = layout(DeviceProfile::StandardPhone, Portrait, Traits { keyboard_type: 4, ..traits() }, Plane::Letters, false);
        // An iPhone number pad has digits and delete, but no return key.
        assert_eq!(pad.keys.len(), 11);
        assert_eq!(find(&pad, "delete").action, KeyAction::Delete);
        assert!(!pad.keys.iter().any(|key| key.action == KeyAction::Return));
    }

    /// A keyboard showing for a text input, with its notifications taken.
    fn shown(traits: Traits) -> SoftKeyboard {
        apply(KeyboardSetting::HardwareConnected(false));
        let mut keyboard = SoftKeyboard::new(DeviceProfile::StandardPhone);
        let query = keyboard.step(Some(0x1000), Portrait, 0).unwrap();
        assert_eq!(query.messages.len(), 6);
        let answers = vec![
            Answer::Word(1),
            Answer::Word(traits.keyboard_type),
            Answer::Word(traits.return_key),
            Answer::Word(traits.autocapitalization),
            Answer::Word(traits.autocorrection),
            Answer::Word(0),
        ];
        query.reply.send(answers).unwrap();
        assert!(keyboard.step(Some(0x1000), Portrait, 1).is_none());
        keyboard
    }

    fn tap(keyboard: &mut SoftKeyboard, label: &str, now: u64) -> Vec<Typed> {
        let layout = keyboard.layout().unwrap().clone();
        let [x, y, w, h] = find(&layout, label).frame;
        let (x, y) = (x + w / 2.0, y + h / 2.0);
        assert_eq!(keyboard.touch(TouchPhase::Began, x, y, now), Some(Vec::new()));
        keyboard.touch(TouchPhase::Ended, x, y, now + 1).unwrap()
    }

    // The software keyboard settings are process-wide, so one test walks
    // through showing, typing, and hiding.
    #[test]
    fn shows_types_and_hides_with_notifications() {
        let mut keyboard = shown(traits());
        let names: Vec<_> = std::iter::from_fn(|| keyboard.next_post(1)).map(|post| post.name).collect();
        assert_eq!(names, ["UIKeyboardWillChangeFrameNotification", "UIKeyboardWillShowNotification"]);
        // The Did notifications come when the slide ends.
        assert!(keyboard.next_post(SLIDE_NS).is_none());
        assert!(!keyboard.idle());
        let did: Vec<_> = std::iter::from_fn(|| keyboard.next_post(SLIDE_NS + 1)).collect();
        assert_eq!(did.len(), 2);
        assert_eq!(did[1].name, "UIKeyboardDidShowNotification");
        assert_eq!(did[1].end, [0.0, 844.0 - 336.0, 390.0, 336.0]);
        assert_eq!(did[1].begin, [0.0, 844.0, 390.0, 0.0]);
        assert_eq!(did[1].duration, 0.25);
        // It slid up from below the screen.
        assert_eq!(keyboard.offset(1), 336.0);
        assert!((keyboard.offset(250_000_001) - 336.0 * 0.058).abs() < 1.0);
        keyboard.step(Some(0x1000), Portrait, SLIDE_NS + 1);
        assert_eq!(keyboard.offset(SLIDE_NS + 1), 0.0);
        assert!(keyboard.idle());

        // Shift types one capital; a double tap locks it.
        assert!(tap(&mut keyboard, "shift", 10).is_empty());
        assert_eq!(tap(&mut keyboard, "H", 20), [Typed::Insert("H".into())]);
        assert_eq!(tap(&mut keyboard, "i", 30), [Typed::Insert("i".into())]);
        assert!(tap(&mut keyboard, "more, numbers", 40).is_empty());
        assert_eq!(tap(&mut keyboard, "1", 50), [Typed::Insert("1".into())]);
        assert_eq!(tap(&mut keyboard, "space", 60), [Typed::Insert(" ".into())]);
        // Space went back to the letters.
        assert_eq!(tap(&mut keyboard, "q", 70), [Typed::Insert("q".into())]);
        assert_eq!(tap(&mut keyboard, "delete", 80), [Typed::DeleteBackward]);
        tap(&mut keyboard, "shift", 1_000_000_000);
        tap(&mut keyboard, "shift", 1_100_000_000);
        assert_eq!(tap(&mut keyboard, "A", 1_200_000_000), [Typed::Insert("A".into())]);
        assert_eq!(tap(&mut keyboard, "B", 1_300_000_000), [Typed::Insert("B".into())]);
        assert_eq!(tap(&mut keyboard, "done", 1_400_000_000), [Typed::Return]);

        // A touch above the keyboard belongs to the app.
        assert!(keyboard.touch(TouchPhase::Began, 100.0, 100.0, 2).is_none());

        // Another input with a number pad moves it at once, with a duration
        // of 0, then posts a second set for the new frame, as Apple's
        // Simulator does.
        let query = keyboard.step(Some(0x3000), Portrait, 1_500_000_000).unwrap();
        query.reply.send([1, 4, 0, 0, 0, 0].map(Answer::Word).to_vec()).unwrap();
        keyboard.step(Some(0x3000), Portrait, 1_500_000_001);
        let moved: Vec<_> = std::iter::from_fn(|| keyboard.next_post(1_500_000_001)).collect();
        assert_eq!(moved.len(), 4);
        assert_eq!(moved[3].name, "UIKeyboardDidShowNotification");
        let pad = [0.0, 844.0 - 291.0, 390.0, 291.0];
        assert_eq!((moved[3].begin[3], moved[3].end, moved[3].duration), (336.0, pad, 0.0));
        let again: Vec<_> = std::iter::from_fn(|| keyboard.next_post(1_500_000_001 + SECOND_SET_NS)).collect();
        assert_eq!(again.len(), 4);
        assert!(again.iter().all(|post| post.begin == pad && post.end == pad && post.duration == 0.0));
        // One of the same height gets that second set alone.
        let query = keyboard.step(Some(0x4000), Portrait, 1_600_000_000).unwrap();
        query.reply.send([1, 4, 0, 0, 0, 0].map(Answer::Word).to_vec()).unwrap();
        keyboard.step(Some(0x4000), Portrait, 1_600_000_001);
        let same: Vec<_> = std::iter::from_fn(|| keyboard.next_post(u64::MAX)).collect();
        assert_eq!(same.len(), 4);
        assert!(same.iter().all(|post| post.begin == pad && post.end == pad));

        // Losing the responder hides it after a moment, unless another
        // input takes over.
        let now = 2_000_000_000;
        assert!(keyboard.step(None, Portrait, now).is_none());
        assert!(keyboard.layout().is_some());
        keyboard.step(None, Portrait, now + HIDE_DELAY_NS);
        assert!(keyboard.layout().is_none());
        // It slides down out of the screen.
        assert!(keyboard.drawn());
        assert_eq!(keyboard.offset(now + HIDE_DELAY_NS), 0.0);
        assert!(keyboard.offset(now + HIDE_DELAY_NS + 100_000_000) > 100.0);
        keyboard.step(None, Portrait, now + HIDE_DELAY_NS + SLIDE_NS);
        assert!(!keyboard.drawn());
        let names: Vec<_> = std::iter::from_fn(|| keyboard.next_post(u64::MAX)).map(|post| post.name).collect();
        assert_eq!(
            names,
            [
                "UIKeyboardWillChangeFrameNotification",
                "UIKeyboardWillHideNotification",
                "UIKeyboardDidChangeFrameNotification",
                "UIKeyboardDidHideNotification"
            ]
        );
        assert!(keyboard.idle());

        // With a hardware keyboard connected, nothing shows.
        apply(KeyboardSetting::HardwareConnected(true));
        let mut keyboard = SoftKeyboard::new(DeviceProfile::StandardPhone);
        // It doesn't even ask the text input for its traits.
        assert!(keyboard.step(Some(0x2000), Portrait, 0).is_none());
        assert!(keyboard.idle());
        assert!(keyboard.layout().is_none());
        // Toggle Software Keyboard shows it anyway.
        apply(KeyboardSetting::ToggleSoftware);
        let query = keyboard.step(Some(0x2000), Portrait, 2).unwrap();
        query.reply.send(vec![Answer::Word(1)]).unwrap();
        keyboard.step(Some(0x2000), Portrait, 3);
        assert!(keyboard.layout().is_some());
        apply(KeyboardSetting::HardwareConnected(true));
    }

    #[test]
    fn draws_over_the_bottom_of_the_frame() {
        let traits = traits();
        let layout = layout(DeviceProfile::IphoneSe, Portrait, traits, Plane::Letters, false);
        let mut keyboard = SoftKeyboard::new(DeviceProfile::IphoneSe);
        keyboard.shown = Some(layout);
        let mut frame = RenderedFrame {
            width: 750,
            height: 1334,
            pixels: vec![0; 750 * 1334 * 4],
            frame_number: 1,
            draw_ops: 0,
            text_glyphs: 0,
        };
        keyboard.overlay(&mut frame, false);
        let pixel = |frame: &RenderedFrame, x: usize, y: usize| frame.pixels[(y * 750 + x) * 4..][..3].to_vec();
        assert_eq!(pixel(&frame, 10, 10), [0, 0, 0]);
        // The keyboard's background along its bottom.
        let background = palette(false).background;
        assert_eq!(pixel(&frame, 375, 1334 - 2), background[..3]);
        let dark = palette(true).background;
        keyboard.overlay(&mut frame, true);
        assert_eq!(pixel(&frame, 375, 1334 - 2), dark[..3]);

        // Sliding up, 0.1 s in: the spring has 45.5 % of the way left, so
        // the keyboard's top is that much of its height lower.
        let height = keyboard.shown.as_ref().unwrap().frame[3];
        keyboard.slide_to(0, height, 0.0);
        keyboard.clock = 100_000_000;
        let left = keyboard.offset(keyboard.clock) / height;
        assert!((left - 0.4553).abs() < 0.001, "{left}");
        let mut frame = RenderedFrame { pixels: vec![0; 750 * 1334 * 4], ..frame };
        keyboard.overlay(&mut frame, false);
        let top = ((667.0 - height) * 2.0) as usize;
        let shifted = top + (left * height * 2.0).round() as usize;
        assert_eq!(pixel(&frame, 375, shifted - 2), [0, 0, 0]);
        assert_eq!(pixel(&frame, 375, shifted + 1), background[..3]);
    }
}
