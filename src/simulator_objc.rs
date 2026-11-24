//! Objective-C fixups the runtime applies to each image as it loads: selector
//! uniquing and the constant literal objects clang emits.
//!
//! Selectors: `@selector(name)` loads a pointer from the image's `__objc_selrefs`,
//! which the linker points at the image's own copy of the name. The Objective-C
//! runtime makes every image's references to one name share one pointer, so code
//! may compare selectors by address, as `FlutterAppDelegate` does when it decides
//! which application delegate messages to forward to plugins. The first image that
//! names a selector defines its canonical string; later images' references and the
//! name fields of their (non-relative) method lists are rewritten to it. Relative
//! method lists name their selectors through selector references.
//!
//! Constant literals: with current Xcode, clang emits `@(n)`, `@[…]`, and `@{…}`
//! literals whose elements are all compile-time constants as statically initialized
//! objects instead of calls to `NSNumber`, `NSArray`, and `NSDictionary` (clang's
//! `-fobjc-constant-literals`, `CGObjCMac.cpp`). Each section holds objects of one
//! class, laid out as clang's `__builtin_NSConstant*` structures:
//!
//! - `__objc_intobj`: `NSConstantIntegerNumber` `{ isa, const char *encoding, long long value }`,
//!   where the encoding is the `@encode` of the literal's type (`i`, `q`, `Q`, `c`, …).
//! - `__objc_floatobj`: `NSConstantFloatNumber` `{ isa, float value }`.
//! - `__objc_doubleobj`: `NSConstantDoubleNumber` `{ isa, double value }`.
//! - `__objc_arrayobj`: `NSConstantArray` `{ isa, uint64_t count, id *objects }`, the
//!   objects in `__objc_arraydata`.
//! - `__objc_dictobj`: `NSConstantDictionary`
//!   `{ isa, uint64_t options, uint64_t count, id *keys, id *objects }`, with the keys
//!   sorted and options 1.
//!
//! The simulator registers each one as a synthetic Foundation object at its own
//! address, so messages, Core Foundation calls, and Swift bridging treat it as the
//! number, array, or dictionary it is. Copying one returns it, as for any immutable
//! collection.

use std::collections::HashMap;

use crate::simulator_darwin::SyntheticObjectKind;

/// Largest literal collection the loader reads.
const MAX_LITERAL_ELEMENTS: u64 = 1 << 16;
/// `method_list_t` flags: relative method lists (16-bit entsize field high bits).
const METHOD_LIST_RELATIVE: u32 = 0x8000_0000;
const METHOD_LIST_ENTSIZE_MASK: u32 = 0x0000_fffc;

/// The class of a statically initialized literal, by the section that holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConstantLiteral {
    Integer,
    Float,
    Double,
    Array,
    Dictionary,
}

impl ConstantLiteral {
    /// The literal class whose objects fill the section named `name` (a 16-byte,
    /// NUL-padded section name), and the size of each object.
    pub fn from_section(name: &[u8]) -> Option<(Self, u64)> {
        let name = name.split(|&byte| byte == 0).next()?;
        Some(match name {
            b"__objc_intobj" => (Self::Integer, 24),
            b"__objc_floatobj" => (Self::Float, 16),
            b"__objc_doubleobj" => (Self::Double, 16),
            b"__objc_arrayobj" => (Self::Array, 24),
            b"__objc_dictobj" => (Self::Dictionary, 40),
            _ => return None,
        })
    }
}

/// Points each selector reference or method name field in `slots` at the canonical
/// string for its name, which the first slot with a new name defines. Returns the
/// (slot, canonical) pairs to store.
pub fn unique_selectors(
    slots: impl IntoIterator<Item = u64>,
    selectors: &mut HashMap<Vec<u8>, u64>,
    word: impl Fn(u64) -> Option<u64>,
    c_string: impl Fn(u64) -> Option<Vec<u8>>,
) -> Result<Vec<(u64, u64)>, String> {
    let mut fixups = Vec::new();
    for slot in slots {
        let pointer = word(slot)
            .ok_or_else(|| format!("Unmapped Objective-C selector reference at {slot:#x}."))?;
        if pointer == 0 {
            continue;
        }
        let name = c_string(pointer)
            .ok_or_else(|| format!("Unmapped Objective-C selector name at {pointer:#x}."))?;
        let canonical = *selectors.entry(name).or_insert(pointer);
        if canonical != pointer {
            fixups.push((slot, canonical));
        }
    }
    Ok(fixups)
}

/// The addresses of the name fields of a method list's entries. Relative lists have
/// none: their entries reach the name through a selector reference.
pub fn method_name_slots(list: u64, word: impl Fn(u64) -> Option<u64>) -> Vec<u64> {
    let Some(header) = word(list) else {
        return Vec::new();
    };
    let flags = header as u32;
    let count = header >> 32;
    let stride = u64::from(flags & METHOD_LIST_ENTSIZE_MASK);
    if list == 0 || flags & METHOD_LIST_RELATIVE != 0 || stride < 24 || count > 1 << 16 {
        return Vec::new();
    }
    (0..count).map(|index| list + 8 + index * stride).collect()
}

/// Reads the literal object of class `kind` at `address`. Dictionary keys become the
/// simulator's key bytes through `key_bytes`.
pub fn literal_object(
    kind: ConstantLiteral,
    address: u64,
    word: impl Fn(u64) -> Option<u64>,
    c_string: impl Fn(u64) -> Option<Vec<u8>>,
    mut key_bytes: impl FnMut(u64) -> Vec<u8>,
) -> Result<SyntheticObjectKind, String> {
    let read = |offset: u64| {
        word(address + offset)
            .ok_or_else(|| format!("Unmapped Objective-C constant literal at {address:#x}."))
    };
    let objects = |start: u64, count: u64| -> Result<Vec<u64>, String> {
        if count > MAX_LITERAL_ELEMENTS {
            return Err(format!(
                "Objective-C constant literal at {address:#x} has {count} elements."
            ));
        }
        (0..count)
            .map(|index| {
                word(start + 8 * index).ok_or_else(|| {
                    format!("Unmapped Objective-C constant literal elements at {start:#x}.")
                })
            })
            .collect()
    };
    Ok(match kind {
        ConstantLiteral::Integer => {
            let encoding = c_string(read(8)?).unwrap_or_default();
            let value = read(16)?;
            match encoding.as_slice() {
                b"B" => SyntheticObjectKind::NumberBool(value & 0xff != 0),
                _ => SyntheticObjectKind::NumberInt(value as i64),
            }
        }
        ConstantLiteral::Float => {
            SyntheticObjectKind::NumberFloat(f64::from(f32::from_bits(read(8)? as u32)))
        }
        ConstantLiteral::Double => SyntheticObjectKind::NumberFloat(f64::from_bits(read(8)?)),
        ConstantLiteral::Array => SyntheticObjectKind::Array {
            items: objects(read(16)?, read(8)?)?,
        },
        ConstantLiteral::Dictionary => {
            let count = read(16)?;
            let keys = objects(read(24)?, count)?;
            let values = objects(read(32)?, count)?;
            SyntheticObjectKind::MutableDictionary {
                entries: keys
                    .into_iter()
                    .zip(values)
                    .map(|(key, value)| (key_bytes(key), value))
                    .collect(),
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// Guest memory made of words and C strings at fixed addresses.
    #[derive(Default)]
    struct Memory {
        words: BTreeMap<u64, u64>,
        strings: BTreeMap<u64, &'static [u8]>,
    }

    impl Memory {
        fn word(&self, address: u64) -> Option<u64> {
            self.words.get(&address).copied()
        }

        fn c_string(&self, address: u64) -> Option<Vec<u8>> {
            self.strings.get(&address).map(|text| text.to_vec())
        }
    }

    #[test]
    fn selector_references_share_the_first_images_string() {
        let mut memory = Memory::default();
        // Image 1 names `init` at 0x100; image 2 names `init` at 0x900 and
        // `application:didReceiveRemoteNotification:fetchCompletionHandler:` at 0x910.
        memory.strings.insert(0x100, b"init");
        memory.strings.insert(0x900, b"init");
        memory.strings.insert(
            0x910,
            b"application:didReceiveRemoteNotification:fetchCompletionHandler:",
        );
        memory.words.insert(0x1000, 0x100);
        memory.words.insert(0x2000, 0x900);
        memory.words.insert(0x2008, 0x910);
        memory.words.insert(0x2010, 0);
        let mut selectors = HashMap::new();
        let first = unique_selectors(
            [0x1000],
            &mut selectors,
            |a| memory.word(a),
            |a| memory.c_string(a),
        )
        .unwrap();
        assert!(first.is_empty());
        let second = unique_selectors(
            [0x2000, 0x2008, 0x2010],
            &mut selectors,
            |a| memory.word(a),
            |a| memory.c_string(a),
        )
        .unwrap();
        assert_eq!(second, vec![(0x2000, 0x100)]);
        assert_eq!(selectors[b"init".as_slice()], 0x100);
        assert_eq!(
            selectors
                [b"application:didReceiveRemoteNotification:fetchCompletionHandler:".as_slice()],
            0x910
        );
    }

    #[test]
    fn method_name_slots_skip_relative_lists() {
        let mut memory = Memory::default();
        // Two 24-byte entries, then a relative list of 12-byte entries.
        memory.words.insert(0x400, (2 << 32) | 24);
        memory.words.insert(0x500, (2 << 32) | 0x8000_000c);
        assert_eq!(
            method_name_slots(0x400, |a| memory.word(a)),
            vec![0x408, 0x420]
        );
        assert!(method_name_slots(0x500, |a| memory.word(a)).is_empty());
        assert!(method_name_slots(0x600, |a| memory.word(a)).is_empty());
    }

    #[test]
    fn reads_constant_literals_as_clang_lays_them_out() {
        let mut memory = Memory::default();
        memory.strings.insert(0x10, b"q");
        memory.strings.insert(0x12, b"B");
        // NSConstantIntegerNumber @(1234567890123LL) and a BOOL.
        memory
            .words
            .extend([(0x108, 0x10), (0x110, 1_234_567_890_123)]);
        memory.words.extend([(0x128, 0x12), (0x130, 1)]);
        // NSConstantFloatNumber @1.5f and NSConstantDoubleNumber @2.5.
        memory.words.insert(0x148, u64::from(1.5_f32.to_bits()));
        memory.words.insert(0x158, 2.5_f64.to_bits());
        // NSConstantArray of two objects.
        memory
            .words
            .extend([(0x168, 2), (0x170, 0x800), (0x800, 0xa0), (0x808, 0xb0)]);
        // NSConstantDictionary {k0: 0xa0, k1: 0xb0} with options 1.
        memory.words.extend([
            (0x188, 1),
            (0x190, 2),
            (0x198, 0x900),
            (0x1a0, 0x910),
            (0x900, 0xc0),
            (0x908, 0xc8),
            (0x910, 0xa0),
            (0x918, 0xb0),
        ]);
        let read = |kind, address| {
            literal_object(
                kind,
                address,
                |a| memory.word(a),
                |a| memory.c_string(a),
                |key| format!("k{}", (key - 0xc0) / 8).into_bytes(),
            )
            .unwrap()
        };
        assert!(matches!(
            read(ConstantLiteral::Integer, 0x100),
            SyntheticObjectKind::NumberInt(1_234_567_890_123)
        ));
        assert!(matches!(
            read(ConstantLiteral::Integer, 0x120),
            SyntheticObjectKind::NumberBool(true)
        ));
        assert!(matches!(
            read(ConstantLiteral::Float, 0x140),
            SyntheticObjectKind::NumberFloat(value) if value == 1.5
        ));
        assert!(matches!(
            read(ConstantLiteral::Double, 0x150),
            SyntheticObjectKind::NumberFloat(value) if value == 2.5
        ));
        let SyntheticObjectKind::Array { items } = read(ConstantLiteral::Array, 0x160) else {
            panic!("not an array");
        };
        assert_eq!(items, vec![0xa0, 0xb0]);
        let SyntheticObjectKind::MutableDictionary { entries } =
            read(ConstantLiteral::Dictionary, 0x180)
        else {
            panic!("not a dictionary");
        };
        assert_eq!(entries.get(b"k0".as_slice()), Some(&0xa0));
        assert_eq!(entries.get(b"k1".as_slice()), Some(&0xb0));
        assert_eq!(
            ConstantLiteral::from_section(b"__objc_doubleobj"),
            Some((ConstantLiteral::Double, 16))
        );
        assert_eq!(
            ConstantLiteral::from_section(b"__objc_arrayobj\0"),
            Some((ConstantLiteral::Array, 24))
        );
        assert_eq!(ConstantLiteral::from_section(b"__objc_arraydata"), None);
    }
}
