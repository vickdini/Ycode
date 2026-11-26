//! Swift's 64-bit immortal UTF-8 representation for guest-owned class names.

use unicode_segmentation::UnicodeSegmentation;

pub const UTF8_BIAS: u64 = 32;
const IMMORTAL: u64 = 1 << 63;
const ASCII_NFC: u64 = 3 << 62;
const TAIL_ALLOCATED: u64 = 1 << 60;
const COUNT_MASK: u64 = (1 << 48) - 1;
const ADDRESS_MASK: u64 = (1 << 60) - 1;

pub fn immortal_string(bytes: &[u8], storage: u64) -> [u64; 2] {
    let flags = TAIL_ALLOCATED | if bytes.is_ascii() { ASCII_NFC } else { 0 };
    [flags | bytes.len() as u64, IMMORTAL | storage]
}

pub fn utf8_location([count, object]: [u64; 2]) -> Option<(u64, usize)> {
    if object >> 60 != 8 || count & TAIL_ALLOCATED == 0 {
        return None;
    }
    let address = (object & ADDRESS_MASK).checked_add(UTF8_BIAS)?;
    Some((address, usize::try_from(count & COUNT_MASK).ok()?))
}

pub fn display_class_name(name: &[u8]) -> Vec<u8> {
    fn identifier<'a>(input: &mut &'a [u8]) -> Option<&'a [u8]> {
        let digits = input
            .iter()
            .take_while(|byte| byte.is_ascii_digit())
            .count();
        let length = std::str::from_utf8(input.get(..digits)?)
            .ok()?
            .parse::<usize>()
            .ok()?;
        let (identifier, rest) = input.get(digits..)?.split_at_checked(length)?;
        *input = rest;
        (!identifier.is_empty()
            && identifier
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_'))
        .then_some(identifier)
    }
    if let Some(mut legacy) = name.strip_prefix(b"_TtC")
        && let Some(module) = identifier(&mut legacy)
        && let Some(class) = identifier(&mut legacy)
        && legacy.is_empty()
    {
        return [module, b".", class].concat();
    }
    name.to_vec()
}

/// Expands a UTF-16 range to include complete composed characters.
pub fn composed_range(value: &str, location: usize, length: usize) -> (usize, usize) {
    let end = location.saturating_add(length.max(1));
    let mut start = None;
    let mut edge = 0;
    for cluster in value.graphemes(true) {
        let next = edge + cluster.encode_utf16().count();
        if location < next && start.is_none() {
            start = Some(edge);
        }
        edge = next;
        if edge >= end {
            break;
        }
    }
    let start = start.unwrap_or(edge);
    (start, edge - start)
}

/// `-[NSString getBytes:maxLength:usedLength:encoding:options:range:remainingRange:]`:
/// the characters of `text` in the UTF-16 `location` and `length`, encoded
/// as `encoding` (an `NSStringEncoding`) without exceeding `max_length` bytes,
/// and how many UTF-16 units they cover. Only whole characters are written.
pub fn encode_utf16_range(
    text: &str,
    location: usize,
    length: usize,
    encoding: u64,
    max_length: usize,
) -> (Vec<u8>, usize) {
    let units: Vec<u16> = text.encode_utf16().collect();
    let end = location.saturating_add(length).min(units.len());
    let slice = units.get(location.min(end)..end).unwrap_or_default();
    let mut output = Vec::new();
    let mut consumed = 0;
    for character in char::decode_utf16(slice.iter().copied()) {
        let character = character.unwrap_or(char::REPLACEMENT_CHARACTER);
        let encoded: Vec<u8> = match encoding {
            // NSUTF16StringEncoding and the little- and big-endian forms.
            10 | 0x9400_0100 => character.encode_utf16(&mut [0; 2]).iter().flat_map(|unit| unit.to_le_bytes()).collect(),
            0x9000_0100 => character.encode_utf16(&mut [0; 2]).iter().flat_map(|unit| unit.to_be_bytes()).collect(),
            // NSUTF32StringEncoding and the little- and big-endian forms.
            0x8c00_0100 | 0x9c00_0100 => u32::from(character).to_le_bytes().to_vec(),
            0x9800_0100 => u32::from(character).to_be_bytes().to_vec(),
            // NSASCIIStringEncoding stops at the first character it can't encode.
            1 if !character.is_ascii() => break,
            _ => character.to_string().into_bytes(),
        };
        if output.len() + encoded.len() > max_length {
            break;
        }
        output.extend(encoded);
        consumed += character.len_utf16();
    }
    (output, consumed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn represents_immortal_class_names_as_swift_utf8() {
        let bytes = display_class_name(b"_TtC6Runner11AppDelegate");
        assert_eq!(bytes, b"Runner.AppDelegate");
        let words = immortal_string(&bytes, 0x1000);
        assert_eq!(words, [0xd000_0000_0000_0012, 0x8000_0000_0000_1000]);
        assert_eq!(utf8_location(words), Some((0x1020, bytes.len())));
        assert_eq!(display_class_name(b"PlainClass"), b"PlainClass");
    }

    #[test]
    fn composed_range_counts_utf16_units() {
        let value = "Ae\u{301}😀Z";
        assert_eq!(composed_range(value, 2, 0), (1, 2));
        assert_eq!(composed_range(value, 2, 2), (1, 4));
        assert_eq!(composed_range(value, 6, 0), (6, 0));
        assert_eq!(composed_range("", 0, 0), (0, 0));
    }

    #[test]
    fn encodes_utf16_ranges() {
        assert_eq!(encode_utf16_range("a😀b", 1, 2, 0x8c00_0100, 4), (0x1f600_u32.to_le_bytes().to_vec(), 2));
        assert_eq!(encode_utf16_range("a😀b", 0, 4, 4, 3), (b"a".to_vec(), 1));
        assert_eq!(encode_utf16_range("ab", 1, 5, 10, 8), (vec![b'b', 0], 1));
        assert_eq!(encode_utf16_range("ab", 3, 1, 4, 8), (Vec::new(), 0));
    }
}
