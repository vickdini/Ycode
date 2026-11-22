//! Swift's 64-bit immortal UTF-8 representation for guest-owned class names.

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
}
