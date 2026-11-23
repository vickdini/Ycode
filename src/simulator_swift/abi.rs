//! Swift ABI layouts shared by the handler groups.
//!
//! Compiled Swift inlines String and Array fast paths, so the host must produce and
//! accept the same bit patterns as the arm64 Swift 5 runtime.

use super::SwiftHost;
use crate::simulator_strings::{UTF8_BIAS, immortal_string, utf8_location};

/// `_StringObject` discriminator bits in the high word.
const STRING_SMALL: u64 = 1 << 61;
const STRING_SMALL_ASCII: u64 = 0xe << 60;
const STRING_SMALL_UTF8: u64 = 0xa << 60;
const SMALL_CAPACITY: usize = 15;

/// Heap object header: metadata pointer, then the inline reference count.
pub const HEAP_OBJECT_HEADER: u64 = 16;
/// Inline reference count of a new object: one strong and one unowned reference.
pub const INITIAL_REFCOUNT: u64 = 3;

/// Array buffer layout after the heap object header.
pub const ARRAY_COUNT_OFFSET: u64 = 16;
pub const ARRAY_CAPACITY_OFFSET: u64 = 24;
pub const ARRAY_ELEMENTS_OFFSET: u64 = 32;

/// Builds a Swift `String` value in two registers. Up to 15 UTF-8 bytes are stored
/// inline. Longer strings are copied to guest memory as an immortal native string.
pub fn make_string(host: &mut dyn SwiftHost, bytes: &[u8]) -> Result<[u64; 2], String> {
    if bytes.len() <= SMALL_CAPACITY {
        return Ok(small_string(bytes));
    }
    let address = host.alloc(bytes.len() + 1)?;
    host.write(address, bytes)?;
    Ok(literal_string(bytes, address))
}

/// A `String` that refers to UTF-8 bytes already in guest memory, such as a
/// compiler-emitted literal. Short strings are still stored inline, as Swift does.
pub fn literal_string(bytes: &[u8], address: u64) -> [u64; 2] {
    if bytes.len() <= SMALL_CAPACITY {
        small_string(bytes)
    } else {
        immortal_string(bytes, address - UTF8_BIAS)
    }
}

fn small_string(bytes: &[u8]) -> [u64; 2] {
    let mut raw = [0_u8; 16];
    raw[..bytes.len()].copy_from_slice(bytes);
    let low = u64::from_le_bytes(raw[..8].try_into().unwrap());
    let high = u64::from_le_bytes(raw[8..].try_into().unwrap());
    let flags = if bytes.is_ascii() {
        STRING_SMALL_ASCII
    } else {
        STRING_SMALL_UTF8
    };
    [low, flags | ((bytes.len() as u64) << 56) | high]
}

/// Reads the UTF-8 contents of a Swift `String` value.
pub fn read_string(host: &dyn SwiftHost, value: [u64; 2]) -> Result<Vec<u8>, String> {
    let [low, high] = value;
    if high & STRING_SMALL != 0 {
        let count = ((high >> 56) & 0xf) as usize;
        let mut raw = [0_u8; 16];
        raw[..8].copy_from_slice(&low.to_le_bytes());
        raw[8..].copy_from_slice(&high.to_le_bytes());
        return raw
            .get(..count)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "Invalid small Swift string count.".into());
    }
    // Native and immortal strings keep UTF-8 bytes after a 32-byte storage header.
    let (address, count) = utf8_location(value)
        .or_else(|| native_location(value))
        .ok_or_else(|| format!("Unsupported Swift string representation {low:#x} {high:#x}."))?;
    host.read(address, count)
        .ok_or_else(|| format!("Swift string bytes outside mapped memory at {address:#x}."))
}

fn native_location([count, object]: [u64; 2]) -> Option<(u64, usize)> {
    const TAIL_ALLOCATED: u64 = 1 << 60;
    if object >> 60 != 0 || count & TAIL_ALLOCATED == 0 {
        return None;
    }
    let address = (object & ((1 << 60) - 1)).checked_add(UTF8_BIAS)?;
    Some((address, usize::try_from(count & ((1 << 48) - 1)).ok()?))
}

/// Allocates a Swift heap object with `size` bytes including the header.
pub fn alloc_object(host: &mut dyn SwiftHost, metadata: u64, size: u64) -> Result<u64, String> {
    let size =
        usize::try_from(size.max(HEAP_OBJECT_HEADER)).map_err(|_| "Swift object size overflow.")?;
    let object = host.alloc(size)?;
    host.write_u64(object, metadata)?;
    host.write_u64(object + 8, INITIAL_REFCOUNT)?;
    Ok(object)
}

/// Allocates a native array buffer (`_ContiguousArrayStorage<Element>`) holding
/// `count` elements of `stride` bytes copied from `elements`.
pub fn alloc_array(
    host: &mut dyn SwiftHost,
    storage_metadata: u64,
    stride: u64,
    count: u64,
    elements: &[u8],
) -> Result<u64, String> {
    let bytes = stride
        .checked_mul(count)
        .filter(|bytes| *bytes as usize == elements.len())
        .ok_or("Swift array element bytes do not match the count.")?;
    let buffer = alloc_object(host, storage_metadata, ARRAY_ELEMENTS_OFFSET + bytes)?;
    host.write_u64(buffer + ARRAY_COUNT_OFFSET, count)?;
    // The low bit marks element types that bridge to Objective-C verbatim.
    host.write_u64(buffer + ARRAY_CAPACITY_OFFSET, count << 1)?;
    host.write(buffer + ARRAY_ELEMENTS_OFFSET, elements)?;
    Ok(buffer)
}

/// Reads `count` and the element bytes of a native array buffer.
pub fn read_array(host: &dyn SwiftHost, buffer: u64, stride: u64) -> Result<Vec<u8>, String> {
    let count = host.read_u64(buffer + ARRAY_COUNT_OFFSET)?;
    let len = count
        .checked_mul(stride)
        .and_then(|len| usize::try_from(len).ok())
        .filter(|len| *len <= 1 << 26)
        .ok_or("Swift array exceeds the size budget.")?;
    host.read(buffer + ARRAY_ELEMENTS_OFFSET, len)
        .ok_or_else(|| format!("Swift array elements outside mapped memory at {buffer:#x}."))
}

/// Size of `Swift.Hasher` in guest memory.
pub const HASHER_SIZE: usize = 72;

/// `Swift.Hasher`: a SipHash-1-3 state behind a tail buffer, laid out as Swift does.
///
/// Guest memory holds the tail buffer (up to seven pending bytes in the low 56 bits
/// and the total byte count modulo 256 in the top byte) followed by `v0`–`v3` and four
/// reserved words. The execution seed is zero, as with `SWIFT_DETERMINISTIC_HASHING`,
/// so hash values are deterministic but differ from Apple's randomly seeded ones.
///
/// Every host handler that hashes must go through this type so that `hashValue`,
/// `hash(into:)`, and `_rawHashValue(seed:)` agree for the same value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hasher {
    tail: u64,
    v: [u64; 4],
}

impl Default for Hasher {
    /// `Hasher()`.
    fn default() -> Self {
        Self::with_raw_seed(0, 0)
    }
}

impl Hasher {
    fn with_raw_seed(k0: u64, k1: u64) -> Self {
        Self {
            tail: 0,
            v: [
                0x736f_6d65_7073_6575 ^ k0,
                0x646f_7261_6e64_6f6d ^ k1,
                0x6c79_6765_6e65_7261 ^ k0,
                0x7465_6462_7974_6573 ^ k1,
            ],
        }
    }

    /// `Hasher(_seed:)`, used by `hashValue` and `_rawHashValue(seed:)`.
    pub fn seeded(seed: i64) -> Self {
        Self::with_raw_seed(seed as u64, 0)
    }

    /// Loads a `Hasher` the guest passed by address (for example `inout Hasher`).
    pub fn load(host: &dyn SwiftHost, address: u64) -> Result<Self, String> {
        let bytes = host
            .read(address, 40)
            .ok_or_else(|| format!("Swift Hasher outside mapped memory at {address:#x}."))?;
        let word = |index: usize| u64::from_le_bytes(bytes[index * 8..][..8].try_into().unwrap());
        Ok(Self {
            tail: word(0),
            v: [word(1), word(2), word(3), word(4)],
        })
    }

    /// Stores the full 72-byte `Hasher` at `address`.
    pub fn store(&self, host: &mut dyn SwiftHost, address: u64) -> Result<(), String> {
        let mut bytes = [0_u8; HASHER_SIZE];
        let words = [self.tail].into_iter().chain(self.v);
        for (slot, word) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(words) {
            slot.copy_from_slice(&word.to_le_bytes());
        }
        host.write(address, &bytes)
    }

    fn round(&mut self) {
        let [v0, v1, v2, v3] = &mut self.v;
        *v0 = v0.wrapping_add(*v1);
        *v1 = v1.rotate_left(13) ^ *v0;
        *v0 = v0.rotate_left(32);
        *v2 = v2.wrapping_add(*v3);
        *v3 = v3.rotate_left(16) ^ *v2;
        *v0 = v0.wrapping_add(*v3);
        *v3 = v3.rotate_left(21) ^ *v0;
        *v2 = v2.wrapping_add(*v1);
        *v1 = v1.rotate_left(17) ^ *v2;
        *v2 = v2.rotate_left(32);
    }

    fn compress(&mut self, message: u64) {
        self.v[3] ^= message;
        self.round();
        self.v[0] ^= message;
    }

    /// `Hasher.combine(bytes:)`.
    pub fn combine_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            let count = (self.tail >> 56) as u8;
            let used = u32::from(count & 7);
            let mut pending = (self.tail & ((1 << 56) - 1)) | (u64::from(byte) << (8 * used));
            if used == 7 {
                self.compress(pending);
                pending = 0;
            }
            self.tail = pending | (u64::from(count.wrapping_add(1)) << 56);
        }
    }

    /// `Hasher.combine(_: UInt64)`, which `Int.hash(into:)` uses.
    pub fn combine_u64(&mut self, value: u64) {
        self.combine_bytes(&value.to_le_bytes());
    }

    /// `Hasher.finalize()`.
    pub fn finalize(mut self) -> i64 {
        self.compress(self.tail);
        self.v[2] ^= 0xff;
        for _ in 0..3 {
            self.round();
        }
        let [v0, v1, v2, v3] = self.v;
        (v0 ^ v1 ^ v2 ^ v3) as i64
    }

    /// `Hasher._hash(seed:_:)`: the one-shot hash behind `Int.hashValue` (seed 0) and
    /// `Int._rawHashValue(seed:)`.
    pub fn hash_u64(seed: i64, value: u64) -> i64 {
        let mut hasher = Self::seeded(seed);
        hasher.combine_u64(value);
        hasher.finalize()
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_support::TestHost;
    use super::*;

    #[test]
    fn hasher_is_deterministic_and_round_trips_through_memory() {
        let mut host = TestHost::new(vec![0; 64]);
        let mut hasher = Hasher::default();
        hasher.combine_u64(42);
        hasher.store(&mut host, 0x7000_0000).unwrap();
        let loaded = Hasher::load(&host, 0x7000_0000).unwrap();
        assert_eq!(loaded, hasher);
        // Tail byte count is in the top byte.
        assert_eq!(host.read_u64(0x7000_0000).unwrap(), 8 << 56);
        assert_eq!(loaded.finalize(), hasher.finalize());
        assert_eq!(Hasher::hash_u64(0, 42), Hasher::hash_u64(0, 42));
        assert_ne!(Hasher::hash_u64(0, 42), Hasher::hash_u64(0, 43));
        assert_ne!(Hasher::hash_u64(1, 42), Hasher::hash_u64(0, 42));
        // Byte-wise and word-wise combining agree.
        let mut bytes = Hasher::default();
        bytes.combine_bytes(&[1, 2, 3]);
        bytes.combine_bytes(&[4, 5, 6, 7, 8]);
        let mut word = Hasher::default();
        word.combine_u64(u64::from_le_bytes([1, 2, 3, 4, 5, 6, 7, 8]));
        assert_eq!(bytes.finalize(), word.finalize());
    }

    #[test]
    fn strings_round_trip_in_small_and_large_forms() {
        let mut host = TestHost::new(vec![0; 64]);
        for text in [
            &b""[..],
            b"Documents",
            b"exactly15bytes!",
            b"/home/ycode/Library/Caches",
            "café".as_bytes(),
        ] {
            let value = make_string(&mut host, text).unwrap();
            assert_eq!(read_string(&host, value).unwrap(), text);
            assert_eq!(value[1] & STRING_SMALL != 0, text.len() <= 15);
        }
        // Swift's empty string literal.
        assert_eq!(
            make_string(&mut host, b"").unwrap(),
            [0, 0xe000_0000_0000_0000]
        );
        // "abc" as Swift stores it inline.
        assert_eq!(
            make_string(&mut host, b"abc").unwrap(),
            [0x63_6261, 0xe300_0000_0000_0000]
        );
    }

    #[test]
    fn arrays_round_trip() {
        let mut host = TestHost::new(vec![0; 64]);
        let elements: Vec<u8> = [7_u64, 9].iter().flat_map(|v| v.to_le_bytes()).collect();
        let buffer = alloc_array(&mut host, 0x1000, 8, 2, &elements).unwrap();
        assert_eq!(host.read_u64(buffer).unwrap(), 0x1000);
        assert_eq!(read_array(&host, buffer, 8).unwrap(), elements);
    }
}
