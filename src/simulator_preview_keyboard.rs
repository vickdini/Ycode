//! Turns the preview window's keyboard input into hardware keyboard input for
//! the app (simulator_keyboard.rs).
//!
//! egui reports keys by name with the modifiers held, the text a key typed as
//! a separate event, clipboard shortcuts as Copy, Cut, and Paste events, and
//! input method compositions as IME events. It doesn't report modifier keys
//! on their own, so the bridge presses and releases them as the modifiers
//! change. On macOS the host's ⌘, ⌃, ⌥, and ⇧ are the same keys on the
//! simulated keyboard. On Windows and Linux, Ctrl is Command, so Ctrl+C,
//! Ctrl+V, and Ctrl+A copy, paste, and select all as in other apps there, and
//! Alt is Option; those hosts have no key for Control.

use std::collections::BTreeSet;

use eframe::egui::{self, Key as HostKey, Modifiers};

use crate::simulator_keyboard::{self, Key, KeyEvent, KeyInput, Modifier, hid};

/// The keyboard state the app has seen.
#[derive(Debug, Default)]
pub struct KeyboardBridge {
    /// The modifiers held down for the app.
    modifiers: Vec<Modifier>,
    /// Keys down for the app, so each release matches a press.
    pressed: BTreeSet<u16>,
    /// Whether the app has marked text from an input method.
    composing: bool,
}

/// The app's modifiers for the host's.
pub fn guest_modifiers(modifiers: Modifiers, mac: bool) -> Vec<Modifier> {
    let mut held = Vec::new();
    if modifiers.shift {
        held.push(Modifier::Shift);
    }
    if mac && modifiers.ctrl {
        held.push(Modifier::Control);
    }
    if modifiers.alt {
        held.push(Modifier::Option);
    }
    if (mac && modifiers.mac_cmd) || (!mac && modifiers.ctrl) {
        held.push(Modifier::Command);
    }
    held
}

fn flags(modifiers: &[Modifier]) -> u64 {
    modifiers.iter().fold(0, |flags, modifier| flags | modifier.flag())
}

/// The HID usage of a host key.
pub fn host_key_code(key: HostKey) -> Option<u16> {
    use HostKey as K;
    let letter = |offset: u16| Some(hid::A + offset);
    Some(match key {
        K::ArrowDown => hid::DOWN,
        K::ArrowLeft => hid::LEFT,
        K::ArrowRight => hid::RIGHT,
        K::ArrowUp => hid::UP,
        K::Escape => hid::ESCAPE,
        K::Tab => hid::TAB,
        K::Backspace => hid::BACKSPACE,
        K::Enter => hid::RETURN,
        K::Space => hid::SPACE,
        K::Insert => 0x49,
        K::Delete => hid::DELETE_FORWARD,
        K::Home => hid::HOME,
        K::End => hid::END,
        K::PageUp => hid::PAGE_UP,
        K::PageDown => hid::PAGE_DOWN,
        K::Minus => 0x2d,
        K::Equals | K::Plus => 0x2e,
        K::OpenBracket | K::OpenCurlyBracket => 0x2f,
        K::CloseBracket | K::CloseCurlyBracket => 0x30,
        K::Backslash | K::Pipe => 0x31,
        K::Semicolon | K::Colon => 0x33,
        K::Quote => 0x34,
        K::Backtick => 0x35,
        K::Comma => 0x36,
        K::Period => 0x37,
        K::Slash | K::Questionmark => 0x38,
        K::Exclamationmark => hid::ONE,
        K::Num0 => hid::ZERO,
        K::Num1 => hid::ONE,
        K::Num2 => hid::ONE + 1,
        K::Num3 => hid::ONE + 2,
        K::Num4 => hid::ONE + 3,
        K::Num5 => hid::ONE + 4,
        K::Num6 => hid::ONE + 5,
        K::Num7 => hid::ONE + 6,
        K::Num8 => hid::ONE + 7,
        K::Num9 => hid::ONE + 8,
        K::A => return letter(0),
        K::B => return letter(1),
        K::C => return letter(2),
        K::D => return letter(3),
        K::E => return letter(4),
        K::F => return letter(5),
        K::G => return letter(6),
        K::H => return letter(7),
        K::I => return letter(8),
        K::J => return letter(9),
        K::K => return letter(10),
        K::L => return letter(11),
        K::M => return letter(12),
        K::N => return letter(13),
        K::O => return letter(14),
        K::P => return letter(15),
        K::Q => return letter(16),
        K::R => return letter(17),
        K::S => return letter(18),
        K::T => return letter(19),
        K::U => return letter(20),
        K::V => return letter(21),
        K::W => return letter(22),
        K::X => return letter(23),
        K::Y => return letter(24),
        K::Z => return letter(25),
        K::F1 => hid::F1,
        K::F2 => hid::F1 + 1,
        K::F3 => hid::F1 + 2,
        K::F4 => hid::F1 + 3,
        K::F5 => hid::F1 + 4,
        K::F6 => hid::F1 + 5,
        K::F7 => hid::F1 + 6,
        K::F8 => hid::F1 + 7,
        K::F9 => hid::F1 + 8,
        K::F10 => hid::F1 + 9,
        K::F11 => hid::F1 + 10,
        K::F12 => hid::F1 + 11,
        _ => return None,
    })
}

impl KeyboardBridge {
    /// The app's input for this frame's events. `current` is the modifiers
    /// held at the end of the frame.
    pub fn translate(&mut self, events: &[egui::Event], current: Modifiers, mac: bool) -> Vec<KeyInput> {
        let mut out = Vec::new();
        // The press whose characters the next text event fills in.
        let mut awaiting_text: Option<usize> = None;
        for event in events {
            match event {
                egui::Event::Key { key, physical_key, pressed, repeat, modifiers } => {
                    self.sync_modifiers(guest_modifiers(*modifiers, mac), &mut out);
                    let Some(code) = host_key_code(physical_key.unwrap_or(*key)) else {
                        continue;
                    };
                    let flags = flags(&self.modifiers);
                    // The characters come from the layout's key, the code from
                    // its position.
                    let labelled = Key::new(host_key_code(*key).unwrap_or(code), flags);
                    let key = Key { code, ..labelled };
                    awaiting_text = None;
                    if !*pressed {
                        if self.pressed.remove(&code) {
                            out.push(KeyInput::Key(KeyEvent::Up(key)));
                        }
                    } else if *repeat && self.pressed.contains(&code) {
                        // UIKit repeats a held key in the text input, not as presses.
                        out.push(KeyInput::Repeat(key));
                        awaiting_text = Some(out.len() - 1);
                    } else {
                        self.pressed.insert(code);
                        out.push(KeyInput::Key(KeyEvent::Down(key)));
                        awaiting_text = Some(out.len() - 1);
                    }
                }
                egui::Event::Text(text) | egui::Event::Ime(egui::ImeEvent::Commit(text)) => {
                    if text.is_empty() {
                        continue;
                    }
                    let filled = awaiting_text.take().and_then(|index| match &mut out[index] {
                        KeyInput::Key(KeyEvent::Down(key)) | KeyInput::Repeat(key)
                            if key.modifiers & (simulator_keyboard::COMMAND | simulator_keyboard::CONTROL) == 0
                                && !key.characters.starts_with("UIKeyInput") =>
                        {
                            *key = Key::with_text(key.code, key.modifiers, text);
                            Some(())
                        }
                        _ => None,
                    });
                    if filled.is_none() {
                        out.push(KeyInput::Text(text.clone()));
                    }
                    self.composing = false;
                }
                egui::Event::Ime(egui::ImeEvent::Preedit(text)) => {
                    if text.is_empty() {
                        if self.composing {
                            out.push(KeyInput::Unmark);
                        }
                        self.composing = false;
                    } else {
                        let length = text.encode_utf16().count();
                        out.push(KeyInput::Marked { text: text.clone(), selection: (length, 0) });
                        self.composing = true;
                    }
                }
                egui::Event::Ime(egui::ImeEvent::Disabled) if self.composing => {
                    out.push(KeyInput::Unmark);
                    self.composing = false;
                }
                // egui turns the clipboard shortcuts into these events
                // without a key press; the key's release still arrives.
                egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_) => {
                    self.sync_modifiers(guest_modifiers(current, mac), &mut out);
                    let code = match event {
                        egui::Event::Copy => hid::A + 2,
                        egui::Event::Cut => hid::A + 23,
                        _ => hid::A + 21,
                    };
                    self.pressed.insert(code);
                    out.push(KeyInput::Key(KeyEvent::Down(Key::new(code, flags(&self.modifiers)))));
                    awaiting_text = None;
                }
                _ => {}
            }
        }
        self.sync_modifiers(guest_modifiers(current, mac), &mut out);
        out
    }

    /// Releases every key, as when the screen loses the keyboard focus.
    pub fn release_all(&mut self) -> Vec<KeyInput> {
        let mut out = Vec::new();
        let flags = flags(&self.modifiers);
        for code in std::mem::take(&mut self.pressed) {
            out.push(KeyInput::Key(KeyEvent::Up(Key::new(code, flags))));
        }
        self.sync_modifiers(Vec::new(), &mut out);
        out
    }

    /// Presses and releases modifier keys so the app's modifiers match `held`.
    fn sync_modifiers(&mut self, held: Vec<Modifier>, out: &mut Vec<KeyInput>) {
        for modifier in self.modifiers.clone().into_iter().rev() {
            if !held.contains(&modifier) {
                self.modifiers.retain(|other| *other != modifier);
                out.push(KeyInput::Key(KeyEvent::Up(Key::new(modifier.code(), flags(&self.modifiers)))));
            }
        }
        for modifier in Modifier::ALL {
            if held.contains(&modifier) && !self.modifiers.contains(&modifier) {
                self.modifiers.push(modifier);
                out.push(KeyInput::Key(KeyEvent::Down(Key::new(modifier.code(), flags(&self.modifiers)))));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simulator_keyboard::{COMMAND, SHIFT};

    fn key(key: HostKey, pressed: bool, modifiers: Modifiers) -> egui::Event {
        egui::Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers }
    }

    fn summary(inputs: &[KeyInput]) -> Vec<String> {
        inputs
            .iter()
            .map(|input| match input {
                KeyInput::Key(event) => format!(
                    "{}{:#x}:{}:{:#x}",
                    if event.is_down() { "down" } else { "up" },
                    event.key().code,
                    event.key().characters.escape_debug(),
                    event.key().modifiers
                ),
                other => format!("{other:?}"),
            })
            .collect()
    }

    #[test]
    fn typed_keys_carry_the_host_text() {
        let mut bridge = KeyboardBridge::default();
        let shift = Modifiers::SHIFT;
        let events = [
            key(HostKey::A, true, shift),
            egui::Event::Text("A".into()),
            key(HostKey::A, false, shift),
            key(HostKey::Q, true, Modifiers::NONE),
            egui::Event::Text("é".into()),
        ];
        let out = bridge.translate(&events, Modifiers::NONE, true);
        assert_eq!(
            summary(&out),
            [
                "down0xe1::0x20000",
                "down0x4:A:0x20000",
                "up0x4:A:0x20000",
                "up0xe1::0x0",
                "down0x14:é:0x0",
            ]
        );
        // A release without a press is dropped.
        let out = bridge.translate(&[key(HostKey::B, false, Modifiers::NONE)], Modifiers::NONE, true);
        assert!(out.is_empty());
        assert_eq!(summary(&bridge.release_all()), ["up0x14:q:0x0"]);
    }

    #[test]
    fn ctrl_is_command_off_macos() {
        assert_eq!(guest_modifiers(Modifiers::CTRL, false), [Modifier::Command]);
        assert_eq!(guest_modifiers(Modifiers::CTRL, true), [Modifier::Control]);
        assert_eq!(guest_modifiers(Modifiers::MAC_CMD | Modifiers::ALT, true), [Modifier::Option, Modifier::Command]);
        let mut bridge = KeyboardBridge::default();
        let out = bridge.translate(&[egui::Event::Copy], Modifiers::CTRL, false);
        assert_eq!(summary(&out), ["down0xe3::0x100000", "down0x6:c:0x100000"]);
        let out = bridge.translate(&[key(HostKey::C, false, Modifiers::CTRL)], Modifiers::NONE, false);
        assert_eq!(summary(&out), ["up0x6:c:0x100000", "up0xe3::0x0"]);
        assert_eq!(COMMAND, 0x100000);
        assert_eq!(SHIFT, 0x20000);
    }

    #[test]
    fn compositions_become_marked_text() {
        let mut bridge = KeyboardBridge::default();
        let events = [
            egui::Event::Ime(egui::ImeEvent::Preedit("にほ".into())),
            egui::Event::Ime(egui::ImeEvent::Commit("日本".into())),
            egui::Event::Ime(egui::ImeEvent::Preedit("x".into())),
            egui::Event::Ime(egui::ImeEvent::Preedit(String::new())),
        ];
        let out = bridge.translate(&events, Modifiers::NONE, true);
        assert_eq!(
            out,
            [
                KeyInput::Marked { text: "にほ".into(), selection: (2, 0) },
                KeyInput::Text("日本".into()),
                KeyInput::Marked { text: "x".into(), selection: (1, 0) },
                KeyInput::Unmark,
            ]
        );
    }

    #[test]
    fn held_keys_repeat_in_the_text_input() {
        let mut bridge = KeyboardBridge::default();
        bridge.translate(&[key(HostKey::Backspace, true, Modifiers::NONE)], Modifiers::NONE, true);
        let repeat = egui::Event::Key {
            key: HostKey::Backspace,
            physical_key: None,
            pressed: true,
            repeat: true,
            modifiers: Modifiers::NONE,
        };
        let out = bridge.translate(&[repeat], Modifiers::NONE, true);
        assert_eq!(out, [KeyInput::Repeat(Key::new(hid::BACKSPACE, 0))]);
    }
}
