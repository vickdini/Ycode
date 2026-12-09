//! `NSUUID` values and `UIDevice.identifierForVendor`.
//!
//! New UUIDs are random (version 4), as `+[NSUUID UUID]` makes them. The vendor
//! identifier is one such UUID per app container, kept in the container's
//! private area, so it stays the same across launches of a mirrored container
//! (`YCODE_APP_CONTAINER`) and changes when the container is new, as iOS
//! changes it when the app is reinstalled.

use crate::simulator_container::Container;
use rand::RngCore;

/// The private container file that holds the vendor identifier.
const VENDOR_FILE: &str = "identifier-for-vendor";

/// A new random UUID (RFC 9562 version 4).
pub fn random() -> [u8; 16] {
    let mut bytes = [0_u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    bytes
}

/// `-[NSUUID UUIDString]`: upper-case hexadecimal in 8-4-4-4-12 groups.
pub fn format(bytes: &[u8; 16]) -> String {
    let hex: String = bytes.iter().map(|byte| format!("{byte:02X}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

/// `-[NSUUID initWithUUIDString:]`: 36 characters in 8-4-4-4-12 groups of
/// hexadecimal digits in either case, or `None`.
pub fn parse(text: &[u8]) -> Option<[u8; 16]> {
    if text.len() != 36 {
        return None;
    }
    let mut digits = Vec::with_capacity(32);
    for (index, &character) in text.iter().enumerate() {
        if matches!(index, 8 | 13 | 18 | 23) {
            if character != b'-' {
                return None;
            }
        } else {
            digits.push((character as char).to_digit(16)? as u8);
        }
    }
    let mut bytes = [0_u8; 16];
    for (byte, pair) in bytes.iter_mut().zip(digits.as_chunks::<2>().0) {
        *byte = pair[0] << 4 | pair[1];
    }
    Some(bytes)
}

/// `UIDevice.identifierForVendor` for the app in `container`, made and kept
/// the first time the app asks.
pub fn vendor_identifier(container: &mut Container) -> [u8; 16] {
    if let Some(bytes) = container.read_private(VENDOR_FILE).and_then(parse) {
        return bytes;
    }
    let bytes = random();
    // Without a mirrored container it lasts as long as the app runs.
    let _ = container.write_private(VENDOR_FILE, format(&bytes).as_bytes());
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuids_round_trip_through_their_strings() {
        let bytes = random();
        assert_eq!(bytes[6] >> 4, 4);
        assert_eq!(bytes[8] >> 6, 2);
        let text = format(&bytes);
        assert_eq!(text.len(), 36);
        assert_eq!(parse(text.as_bytes()), Some(bytes));
        assert_eq!(
            parse(b"e621e1f8-c36c-495a-93fc-0c247a3e6e5f").map(|bytes| format(&bytes)),
            Some("E621E1F8-C36C-495A-93FC-0C247A3E6E5F".to_owned())
        );
        assert_eq!(parse(b"E621E1F8C36C495A93FC0C247A3E6E5F"), None);
        assert_eq!(parse(b"E621E1F8-C36C-495A-93FC-0C247A3E6E5G"), None);
        assert_eq!(parse(b"E621E1F8-C36C-495A-93FC_0C247A3E6E5F"), None);
    }

    #[test]
    fn the_vendor_identifier_stays_with_the_container() {
        let mut container = Container::new();
        let first = vendor_identifier(&mut container);
        assert_eq!(vendor_identifier(&mut container), first);
        assert_ne!(vendor_identifier(&mut Container::new()), first);
    }
}
