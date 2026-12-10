//! Hardware keyboard input.
//!
//! UIKit delivers each key of a hardware keyboard as a `UIPress` in a
//! `UIPressesEvent`, through `pressesBegan:withEvent:` and
//! `pressesEnded:withEvent:` on the first responder. The press carries a
//! `UIKey` with the key's HID usage, the characters it types, and the
//! modifier flags. When no responder handles a key, UIKit types its
//! characters into the focused text input with `insertText:` or
//! `deleteBackward`. Flutter's engine handles presses in
//! `FlutterViewController`, sends them to Dart as key events, and passes keys
//! Dart leaves unhandled to `[super pressesBegan:withEvent:]`, so typing reaches
//! text fields while arrows, shortcuts, and focus traversal stay in Dart.
//!
//! This module holds the key tables, the synthetic `UIKey`, `UIPress`, and
//! `UIPressesEvent` objects, scripted key sequences (`YCODE_KEYS`), and the
//! default text input for unhandled keys.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};

/// `UIKeyModifierFlags`.
pub const ALPHA_SHIFT: u64 = 1 << 16;
pub const SHIFT: u64 = 1 << 17;
pub const CONTROL: u64 = 1 << 18;
pub const ALTERNATE: u64 = 1 << 19;
pub const COMMAND: u64 = 1 << 20;

/// `UIKeyboardHIDUsage` values for the keys the simulator names.
pub mod hid {
    pub const A: u16 = 0x04;
    pub const ONE: u16 = 0x1e;
    pub const ZERO: u16 = 0x27;
    pub const RETURN: u16 = 0x28;
    pub const ESCAPE: u16 = 0x29;
    pub const BACKSPACE: u16 = 0x2a;
    pub const TAB: u16 = 0x2b;
    pub const SPACE: u16 = 0x2c;
    pub const CAPS_LOCK: u16 = 0x39;
    pub const F1: u16 = 0x3a;
    pub const HOME: u16 = 0x4a;
    pub const PAGE_UP: u16 = 0x4b;
    pub const DELETE_FORWARD: u16 = 0x4c;
    pub const END: u16 = 0x4d;
    pub const PAGE_DOWN: u16 = 0x4e;
    pub const RIGHT: u16 = 0x4f;
    pub const LEFT: u16 = 0x50;
    pub const DOWN: u16 = 0x51;
    pub const UP: u16 = 0x52;
    pub const LEFT_CONTROL: u16 = 0xe0;
    pub const LEFT_SHIFT: u16 = 0xe1;
    pub const LEFT_ALT: u16 = 0xe2;
    pub const LEFT_GUI: u16 = 0xe3;
}

/// The US layout's punctuation keys: HID usage, character, shifted character.
const PUNCTUATION: [(u16, char, char); 11] = [
    (0x2d, '-', '_'),
    (0x2e, '=', '+'),
    (0x2f, '[', '{'),
    (0x30, ']', '}'),
    (0x31, '\\', '|'),
    (0x33, ';', ':'),
    (0x34, '\'', '"'),
    (0x35, '`', '~'),
    (0x36, ',', '<'),
    (0x37, '.', '>'),
    (0x38, '/', '?'),
];
const SHIFTED_DIGITS: [char; 10] = [')', '!', '@', '#', '$', '%', '^', '&', '*', '('];

/// A modifier key and the flag it sets while held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Modifier {
    Shift,
    Control,
    Option,
    Command,
}

impl Modifier {
    pub const ALL: [Self; 4] = [Self::Shift, Self::Control, Self::Option, Self::Command];

    pub fn flag(self) -> u64 {
        match self {
            Self::Shift => SHIFT,
            Self::Control => CONTROL,
            Self::Option => ALTERNATE,
            Self::Command => COMMAND,
        }
    }

    /// The left-hand key's HID usage.
    pub fn code(self) -> u16 {
        match self {
            Self::Shift => hid::LEFT_SHIFT,
            Self::Control => hid::LEFT_CONTROL,
            Self::Option => hid::LEFT_ALT,
            Self::Command => hid::LEFT_GUI,
        }
    }

    fn from_code(code: u16) -> Option<Self> {
        match code {
            0xe0 | 0xe4 => Some(Self::Control),
            0xe1 | 0xe5 => Some(Self::Shift),
            0xe2 | 0xe6 => Some(Self::Option),
            0xe3 | 0xe7 => Some(Self::Command),
            _ => None,
        }
    }

    fn parse(name: &str) -> Option<Self> {
        match name {
            "shift" => Some(Self::Shift),
            "ctrl" | "control" => Some(Self::Control),
            "alt" | "opt" | "option" => Some(Self::Option),
            "cmd" | "command" | "meta" => Some(Self::Command),
            _ => None,
        }
    }
}

/// One key of a hardware keyboard as `UIKey` describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Key {
    /// The `UIKeyboardHIDUsage`.
    pub code: u16,
    /// `characters`: what the key types with the modifiers held.
    pub characters: String,
    /// `charactersIgnoringModifiers`.
    pub unmodified: String,
    /// `modifierFlags`.
    pub modifiers: u64,
}

impl Key {
    /// The key with this HID usage and modifier flags, with the characters
    /// it types on a US layout.
    pub fn new(code: u16, modifiers: u64) -> Self {
        let (base, shifted) = key_characters(code);
        let shift = modifiers & (SHIFT | ALPHA_SHIFT) != 0;
        let characters = if modifiers & CONTROL != 0
            && let Some(letter) = base.chars().next().filter(char::is_ascii_lowercase)
            && base.len() == 1
        {
            // Control-letter types the matching C0 control character.
            char::from(letter as u8 - b'a' + 1).to_string()
        } else if shift {
            shifted.clone()
        } else {
            base.clone()
        };
        Self { code, characters, unmodified: base, modifiers }
    }

    /// The key with this HID usage and modifier flags that types `text`, as
    /// a host keyboard with another layout reports it.
    pub fn with_text(code: u16, modifiers: u64, text: &str) -> Self {
        let mut key = Self::new(code, modifiers);
        if !text.is_empty() && modifiers & (CONTROL | COMMAND) == 0 {
            key.characters = text.to_owned();
            if key.unmodified.is_empty() || key.unmodified.starts_with("UIKeyInput") {
                key.unmodified = text.to_lowercase();
            }
        }
        key
    }
}

/// The characters a key types on a US layout, without and with Shift. Keys
/// that type nothing have UIKit's `UIKeyInput…` names or empty strings.
fn key_characters(code: u16) -> (String, String) {
    let pair = |base: &str, shifted: &str| (base.to_owned(), shifted.to_owned());
    match code {
        0x04..=0x1d => {
            let letter = char::from(b'a' + (code - hid::A) as u8);
            (letter.to_string(), letter.to_ascii_uppercase().to_string())
        }
        0x1e..=0x27 => {
            let digit = (code - hid::ONE + 1) % 10;
            (digit.to_string(), SHIFTED_DIGITS[usize::from(digit)].to_string())
        }
        hid::RETURN => pair("\r", "\r"),
        hid::ESCAPE => pair("UIKeyInputEscape", "UIKeyInputEscape"),
        hid::BACKSPACE => pair("\u{8}", "\u{8}"),
        hid::TAB => pair("\t", "\t"),
        hid::SPACE => pair(" ", " "),
        0x3a..=0x45 => {
            let name = format!("UIKeyInputF{}", code - hid::F1 + 1);
            (name.clone(), name)
        }
        hid::HOME => pair("UIKeyInputHome", "UIKeyInputHome"),
        hid::END => pair("UIKeyInputEnd", "UIKeyInputEnd"),
        hid::PAGE_UP => pair("UIKeyInputPageUp", "UIKeyInputPageUp"),
        hid::PAGE_DOWN => pair("UIKeyInputPageDown", "UIKeyInputPageDown"),
        hid::DELETE_FORWARD => pair("\u{7f}", "\u{7f}"),
        hid::RIGHT => pair("UIKeyInputRightArrow", "UIKeyInputRightArrow"),
        hid::LEFT => pair("UIKeyInputLeftArrow", "UIKeyInputLeftArrow"),
        hid::DOWN => pair("UIKeyInputDownArrow", "UIKeyInputDownArrow"),
        hid::UP => pair("UIKeyInputUpArrow", "UIKeyInputUpArrow"),
        _ => match PUNCTUATION.iter().find(|entry| entry.0 == code) {
            Some(&(_, base, shifted)) => (base.to_string(), shifted.to_string()),
            None => (String::new(), String::new()),
        },
    }
}

/// The HID usage of a named key: a letter, digit, or punctuation character,
/// or a name such as `left`, `return`, or `f5`.
pub fn named_key(name: &str) -> Option<u16> {
    let mut chars = name.chars();
    if let (Some(c), None) = (chars.next(), chars.clone().next()) {
        return char_key(c).map(|(code, _)| code);
    }
    let code = match name {
        "left" => hid::LEFT,
        "right" => hid::RIGHT,
        "up" => hid::UP,
        "down" => hid::DOWN,
        "home" => hid::HOME,
        "end" => hid::END,
        "pageup" => hid::PAGE_UP,
        "pagedown" => hid::PAGE_DOWN,
        "return" | "enter" => hid::RETURN,
        "esc" | "escape" => hid::ESCAPE,
        "backspace" => hid::BACKSPACE,
        "delete" | "forwarddelete" => hid::DELETE_FORWARD,
        "tab" => hid::TAB,
        "space" => hid::SPACE,
        "capslock" => hid::CAPS_LOCK,
        "semicolon" => 0x33,
        "plus" => 0x2e,
        _ => {
            let number = name.strip_prefix('f')?.parse::<u16>().ok()?;
            if !(1..=12).contains(&number) {
                return None;
            }
            hid::F1 + number - 1
        }
    };
    Some(code)
}

/// The key and Shift state that type an ASCII character on a US layout.
pub fn char_key(c: char) -> Option<(u16, bool)> {
    match c {
        'a'..='z' => Some((hid::A + (c as u16 - 'a' as u16), false)),
        'A'..='Z' => Some((hid::A + (c as u16 - 'A' as u16), true)),
        '1'..='9' => Some((hid::ONE + (c as u16 - '1' as u16), false)),
        '0' => Some((hid::ZERO, false)),
        ' ' => Some((hid::SPACE, false)),
        '\n' => Some((hid::RETURN, false)),
        '\t' => Some((hid::TAB, false)),
        _ => {
            if let Some(digit) = SHIFTED_DIGITS.iter().position(|&shifted| shifted == c) {
                let code = if digit == 0 { hid::ZERO } else { hid::ONE + digit as u16 - 1 };
                return Some((code, true));
            }
            PUNCTUATION.iter().find_map(|&(code, base, shifted)| {
                (c == base).then_some((code, false)).or((c == shifted).then_some((code, true)))
            })
        }
    }
}

/// A key going down or coming up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyEvent {
    Down(Key),
    Up(Key),
}

impl KeyEvent {
    pub fn key(&self) -> &Key {
        match self {
            Self::Down(key) | Self::Up(key) => key,
        }
    }

    pub fn is_down(&self) -> bool {
        matches!(self, Self::Down(_))
    }

    /// The `UIPressPhase`: began or ended.
    pub fn phase(&self) -> u64 {
        if self.is_down() { 0 } else { 3 }
    }

    /// The responder method that delivers this event.
    pub fn selector(&self) -> &'static [u8] {
        if self.is_down() { b"pressesBegan:withEvent:" } else { b"pressesEnded:withEvent:" }
    }
}

/// The events of pressing `code` while holding `modifiers`: each modifier
/// goes down in turn, then the key goes down and up, then the modifiers come
/// up in reverse order. A modifier's own flag is set while it is down.
pub fn chord(modifiers: &[Modifier], code: u16) -> Vec<KeyEvent> {
    let mut events = Vec::new();
    let mut flags = 0;
    for modifier in modifiers {
        flags |= modifier.flag();
        events.push(KeyEvent::Down(Key::new(modifier.code(), flags)));
    }
    if let Some(modifier) = Modifier::from_code(code) {
        flags |= modifier.flag();
    }
    events.push(KeyEvent::Down(Key::new(code, flags)));
    if let Some(modifier) = Modifier::from_code(code) {
        flags &= !modifier.flag();
    }
    events.push(KeyEvent::Up(Key::new(code, flags)));
    for modifier in modifiers.iter().rev() {
        flags &= !modifier.flag();
        events.push(KeyEvent::Up(Key::new(modifier.code(), flags)));
    }
    events
}

/// Keyboard input waiting for the app: key events, and text that arrives
/// without a key, such as committed IME text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyInput {
    Key(KeyEvent),
    Text(String),
    /// Marked (composing) text from an input method, with the selection inside it.
    Marked { text: String, selection: (usize, usize) },
    /// The input method committed or cancelled its composition.
    Unmark,
    /// A held key repeating, which UIKit types into the text input without
    /// sending presses.
    Repeat(Key),
}

/// Parses a `YCODE_KEYS` script: steps separated by semicolons, each a key
/// with optional modifiers joined by `+`, such as `left`, `shift+left`, or
/// `cmd+v`, or `type:` followed by text to type key by key. Characters
/// without a key on the US layout arrive through `insertText:`, as from an
/// input method. Each step is delivered after the app has drawn a frame since
/// the previous one.
pub fn parse_script(spec: &str) -> Result<Vec<Vec<KeyInput>>, String> {
    let mut steps = Vec::new();
    for step in spec.split(';') {
        if let Some(text) = step.strip_prefix("type:") {
            for c in text.chars() {
                steps.push(match char_key(c) {
                    Some((code, shift)) => {
                        let modifiers: &[Modifier] = if shift { &[Modifier::Shift] } else { &[] };
                        chord(modifiers, code).into_iter().map(KeyInput::Key).collect()
                    }
                    None => vec![KeyInput::Text(c.to_string())],
                });
            }
            continue;
        }
        if let Some(text) = step.strip_prefix("mark:") {
            let length = text.chars().count();
            steps.push(vec![KeyInput::Marked { text: text.to_owned(), selection: (length, 0) }]);
            continue;
        }
        if let Some(text) = step.strip_prefix("commit:") {
            steps.push(vec![KeyInput::Text(text.to_owned())]);
            continue;
        }
        let step = step.trim();
        if step.is_empty() {
            continue;
        }
        let lower = step.to_ascii_lowercase();
        let mut parts: Vec<&str> = lower.split('+').collect();
        // `cmd++` presses Command and the plus key.
        if lower.ends_with("++") {
            parts.truncate(parts.len() - 2);
            parts.push("plus");
        }
        let key = parts.pop().unwrap_or_default();
        let mut modifiers = Vec::new();
        for part in parts {
            let modifier = Modifier::parse(part)
                .ok_or_else(|| format!("unknown modifier {part:?} in {step:?}"))?;
            if !modifiers.contains(&modifier) {
                modifiers.push(modifier);
            }
        }
        let code = match Modifier::parse(key) {
            Some(modifier) => modifier.code(),
            None => named_key(key).ok_or_else(|| format!("unknown key {key:?} in {step:?}"))?,
        };
        steps.push(chord(&modifiers, code).into_iter().map(KeyInput::Key).collect());
    }
    Ok(steps)
}

/// Keyboard input for a running app.
#[derive(Debug, Default)]
pub struct KeyboardIo {
    queue: VecDeque<KeyInput>,
    /// Scripted steps still to come; each waits for a frame after the last.
    steps: VecDeque<Vec<KeyInput>>,
    /// The frame count when the last scripted input went to the app.
    last_dispatch_frame: Option<u64>,
}

impl KeyboardIo {
    pub fn scripted(steps: Vec<Vec<KeyInput>>) -> Self {
        Self { steps: steps.into(), ..Self::default() }
    }

    /// Queues input from the preview window, which needs no pacing.
    pub fn push(&mut self, input: KeyInput) {
        self.queue.push_back(input);
    }

    pub fn has_input(&self, rendered_frames: u64) -> bool {
        !self.queue.is_empty() || (!self.steps.is_empty() && self.step_ready(rendered_frames))
    }

    fn step_ready(&self, rendered_frames: u64) -> bool {
        self.last_dispatch_frame.is_none_or(|frame| rendered_frames > frame)
    }

    /// The next input for the app, if any is due.
    pub fn next(&mut self, rendered_frames: u64) -> Option<KeyInput> {
        if self.queue.is_empty()
            && self.step_ready(rendered_frames)
            && let Some(step) = self.steps.pop_front()
        {
            self.queue.extend(step);
            self.last_dispatch_frame = Some(rendered_frames);
        }
        self.queue.pop_front()
    }

    /// The scripted keys' progress, for error messages.
    pub fn describe(&self, rendered_frames: u64) -> String {
        format!(
            "keys: {} queued, {} scripted steps left, last step at frame {:?} of {rendered_frames}",
            self.queue.len(),
            self.steps.len(),
            self.last_dispatch_frame
        )
    }

    /// Lets the next scripted step go without a frame, when the app went idle
    /// after the last one without drawing. Returns whether a step was waiting.
    pub fn release_stalled_step(&mut self, rendered_frames: u64) -> bool {
        if self.queue.is_empty() && !self.steps.is_empty() && !self.step_ready(rendered_frames) {
            self.last_dispatch_frame = None;
            return true;
        }
        false
    }

    /// Whether all scripted input has gone to the app and a frame has been
    /// drawn since.
    pub fn idle(&self, rendered_frames: u64) -> bool {
        self.queue.is_empty() && self.steps.is_empty() && self.step_ready(rendered_frames)
    }
}

/// What UIKit types into the focused text input for a key no responder
/// handled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DefaultAction {
    Insert(String),
    DeleteBackward,
    DeleteForward,
}

pub fn default_action(event: &KeyEvent) -> Option<DefaultAction> {
    let KeyEvent::Down(key) = event else {
        return None;
    };
    match key.code {
        hid::BACKSPACE => return Some(DefaultAction::DeleteBackward),
        hid::DELETE_FORWARD => return Some(DefaultAction::DeleteForward),
        _ => {}
    }
    if key.modifiers & (COMMAND | CONTROL) != 0 {
        return None;
    }
    match key.code {
        hid::RETURN => Some(DefaultAction::Insert("\n".into())),
        hid::TAB => Some(DefaultAction::Insert("\t".into())),
        _ if key.characters.is_empty()
            || key.characters.starts_with("UIKeyInput")
            || key.characters.chars().any(char::is_control) =>
        {
            None
        }
        _ => Some(DefaultAction::Insert(key.characters.clone())),
    }
}

/// An argument of a message the simulator sends on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Argument {
    Object(u64),
    Integer(i64),
    EmptyString,
    /// An interned string.
    String(&'static [u8]),
    /// A selector, by name.
    Selector(&'static [u8]),
}

/// A message to send to the app: receiver, selector, and arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub receiver: u64,
    pub selector: &'static [u8],
    pub arguments: Vec<Argument>,
}

/// Forward Delete in a `UITextInput`, which UIKit performs with the text
/// input's own methods: with a selection it deletes the selection, otherwise
/// the character after the insertion point.
#[derive(Clone, Debug)]
pub struct ForwardDelete {
    input: u64,
    step: u8,
    start: u64,
}

impl ForwardDelete {
    pub fn new(input: u64) -> Self {
        Self { input, step: 0, start: 0 }
    }

    /// Takes the previous message's result and returns the next message, or
    /// `None` when the deletion is complete.
    pub fn advance(&mut self, result: u64) -> Option<Message> {
        let input = self.input;
        let message = |receiver, selector, arguments| Some(Message { receiver, selector, arguments });
        self.step += 1;
        match self.step {
            1 => message(input, b"selectedTextRange", vec![]),
            2 if result == 0 => None,
            2 => {
                self.start = result;
                message(result, b"isEmpty", vec![])
            }
            // A selection: delete it.
            3 if result & 0xff == 0 => {
                self.step = 6;
                message(input, b"deleteBackward", vec![])
            }
            3 => message(self.start, b"start", vec![]),
            4 if result == 0 => None,
            4 => {
                self.start = result;
                message(input, b"positionFromPosition:offset:", vec![Argument::Object(result), Argument::Integer(1)])
            }
            // At the end of the text there is nothing to delete.
            5 if result == 0 => None,
            5 => message(
                input,
                b"textRangeFromPosition:toPosition:",
                vec![Argument::Object(self.start), Argument::Object(result)],
            ),
            6 if result == 0 => None,
            6 => message(input, b"replaceRange:withText:", vec![Argument::Object(result), Argument::EmptyString]),
            _ => None,
        }
    }
}

/// The on-screen keyboard's return key. UIKit's keyboard asks the text
/// input's `shouldChangeTextInRange:replacementText:` before it inserts the
/// newline, and Flutter answers there by performing the field's text input
/// action (and declining the newline unless it is a multiline field).
#[derive(Clone, Debug)]
pub struct ReturnKey {
    input: u64,
    step: u8,
}

impl ReturnKey {
    pub fn new(input: u64) -> Self {
        Self { input, step: 0 }
    }

    /// Takes the previous message's result and returns the next message, or
    /// `None` when the key is done.
    pub fn advance(&mut self, result: u64) -> Option<Message> {
        const SHOULD_CHANGE: &[u8] = b"shouldChangeTextInRange:replacementText:";
        let input = self.input;
        let message = |selector, arguments| Some(Message { receiver: input, selector, arguments });
        let insert = || message(b"insertText:".as_slice(), vec![Argument::String(b"\n")]);
        self.step += 1;
        match self.step {
            1 => message(b"respondsToSelector:", vec![Argument::Selector(SHOULD_CHANGE)]),
            2 if result & 0xff == 0 => {
                self.step = 4;
                insert()
            }
            2 => message(b"selectedTextRange", vec![]),
            3 if result == 0 => {
                self.step = 4;
                insert()
            }
            3 => message(SHOULD_CHANGE, vec![Argument::Object(result), Argument::String(b"\n")]),
            4 if result & 0xff != 0 => insert(),
            _ => None,
        }
    }
}

/// Text input edits that take several messages to the app.
#[derive(Clone, Debug)]
pub enum TextEdit {
    ForwardDelete(ForwardDelete),
    Return(ReturnKey),
}

impl TextEdit {
    pub fn advance(&mut self, result: u64) -> Option<Message> {
        match self {
            Self::ForwardDelete(delete) => delete.advance(result),
            Self::Return(key) => key.advance(result),
        }
    }
}

/// Whether the app has a focused text input. The preview reads it to decide
/// which shortcuts go to the app.
static TEXT_INPUT_FOCUSED: AtomicBool = AtomicBool::new(false);

pub fn set_text_input_focused(focused: bool) {
    TEXT_INPUT_FOCUSED.store(focused, Ordering::Relaxed);
}

pub fn text_input_focused() -> bool {
    TEXT_INPUT_FOCUSED.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_type_us_layout_characters() {
        let key = Key::new(hid::A, 0);
        assert_eq!((key.characters.as_str(), key.unmodified.as_str()), ("a", "a"));
        assert_eq!(Key::new(hid::A, SHIFT).characters, "A");
        assert_eq!(Key::new(hid::A + 10, CONTROL).characters, "\u{b}");
        assert_eq!(Key::new(hid::ONE + 1, SHIFT).characters, "@");
        assert_eq!(Key::new(hid::LEFT, SHIFT).characters, "UIKeyInputLeftArrow");
        assert_eq!(char_key('?'), Some((0x38, true)));
        assert_eq!(char_key(')'), Some((hid::ZERO, true)));
        assert_eq!(char_key('é'), None);
    }

    #[test]
    fn chords_press_modifiers_around_the_key() {
        let events = chord(&[Modifier::Shift, Modifier::Command], hid::LEFT);
        let summary: Vec<_> =
            events.iter().map(|event| (event.is_down(), event.key().code, event.key().modifiers)).collect();
        assert_eq!(
            summary,
            [
                (true, hid::LEFT_SHIFT, SHIFT),
                (true, hid::LEFT_GUI, SHIFT | COMMAND),
                (true, hid::LEFT, SHIFT | COMMAND),
                (false, hid::LEFT, SHIFT | COMMAND),
                (false, hid::LEFT_GUI, SHIFT),
                (false, hid::LEFT_SHIFT, 0),
            ]
        );
        let alone = chord(&[], hid::LEFT_SHIFT);
        assert_eq!(alone[0].key().modifiers, SHIFT);
        assert_eq!(alone[1].key().modifiers, 0);
    }

    #[test]
    fn scripts_parse_keys_text_and_modifiers() {
        let steps = parse_script("type:Hi é;shift+left;Cmd+V;f5;cmd++").unwrap();
        assert_eq!(steps.len(), 8);
        // Typing "H" holds Shift.
        assert_eq!(steps[0].len(), 4);
        assert_eq!(steps[3], [KeyInput::Text("é".into())]);
        assert_eq!(steps[4][1], KeyInput::Key(KeyEvent::Down(Key::new(hid::LEFT, SHIFT))));
        assert_eq!(steps[5][1], KeyInput::Key(KeyEvent::Down(Key::new(0x19, COMMAND))));
        assert_eq!(steps[6][0], KeyInput::Key(KeyEvent::Down(Key::new(hid::F1 + 4, 0))));
        assert_eq!(steps[7][1], KeyInput::Key(KeyEvent::Down(Key::new(0x2e, COMMAND))));
        assert!(parse_script("hyper+a").is_err());
        assert!(parse_script("banana").is_err());
    }

    #[test]
    fn unhandled_keys_type_into_text_input() {
        let down = |code, modifiers| KeyEvent::Down(Key::new(code, modifiers));
        assert_eq!(default_action(&down(hid::A, SHIFT)), Some(DefaultAction::Insert("A".into())));
        assert_eq!(default_action(&down(hid::BACKSPACE, 0)), Some(DefaultAction::DeleteBackward));
        assert_eq!(default_action(&down(hid::RETURN, 0)), Some(DefaultAction::Insert("\n".into())));
        assert_eq!(default_action(&down(hid::A, COMMAND)), None);
        assert_eq!(default_action(&down(hid::LEFT, 0)), None);
        assert_eq!(default_action(&down(hid::LEFT_SHIFT, SHIFT)), None);
        assert_eq!(default_action(&KeyEvent::Up(Key::new(hid::A, 0))), None);
    }

    #[test]
    fn forward_delete_uses_text_input_methods() {
        let mut delete = ForwardDelete::new(1);
        let selectors: Vec<_> = [0, 10, 1, 20, 30, 40]
            .into_iter()
            .map_while(|result| delete.advance(result).map(|message| message.selector))
            .collect();
        assert_eq!(
            selectors,
            [
                b"selectedTextRange".as_slice(),
                b"isEmpty",
                b"start",
                b"positionFromPosition:offset:",
                b"textRangeFromPosition:toPosition:",
                b"replaceRange:withText:",
            ]
        );
        assert_eq!(delete.advance(0), None);
        // With a selection, Forward Delete deletes it.
        let mut delete = ForwardDelete::new(1);
        delete.advance(0);
        delete.advance(10);
        assert_eq!(delete.advance(0).unwrap().selector, b"deleteBackward");
        assert_eq!(delete.advance(0), None);
        // At the end of the text, nothing happens.
        let mut delete = ForwardDelete::new(1);
        for result in [0, 10, 1, 20] {
            delete.advance(result);
        }
        assert_eq!(delete.advance(0), None);
    }

    #[test]
    fn return_asks_the_text_input_first() {
        let run = |results: &[u64]| -> Vec<&'static [u8]> {
            let mut key = ReturnKey::new(1);
            results.iter().map_while(|&result| key.advance(result).map(|message| message.selector)).collect()
        };
        let should = b"shouldChangeTextInRange:replacementText:".as_slice();
        // Flutter performs the action and declines the newline.
        assert_eq!(run(&[0, 1, 10, 0]), [b"respondsToSelector:".as_slice(), b"selectedTextRange", should]);
        // A multiline field takes it.
        assert_eq!(run(&[0, 1, 10, 1, 0]), [b"respondsToSelector:".as_slice(), b"selectedTextRange", should, b"insertText:"]);
        // A text input without the method gets the newline at once.
        assert_eq!(run(&[0, 0, 0]), [b"respondsToSelector:".as_slice(), b"insertText:"]);
    }

    #[test]
    fn scripted_steps_wait_for_a_frame() {
        let mut io = KeyboardIo::scripted(parse_script("a;b").unwrap());
        assert!(io.has_input(1));
        assert!(matches!(io.next(1), Some(KeyInput::Key(KeyEvent::Down(_)))));
        assert!(matches!(io.next(1), Some(KeyInput::Key(KeyEvent::Up(_)))));
        assert_eq!(io.next(1), None);
        assert!(!io.has_input(1));
        assert!(!io.idle(1));
        assert!(io.next(2).is_some());
        io.next(2);
        assert!(!io.idle(2));
        assert!(io.idle(3));
    }

    #[test]
    fn a_stalled_step_can_go_without_a_frame() {
        let mut io = KeyboardIo::scripted(parse_script("a;b").unwrap());
        assert!(!io.release_stalled_step(1));
        io.next(1);
        io.next(1);
        assert!(!io.has_input(1));
        assert!(io.release_stalled_step(1));
        assert!(io.has_input(1));
        io.next(1);
        io.next(1);
        assert!(!io.release_stalled_step(1));
    }
}
