//! dyld chained fixups from LC_DYLD_CHAINED_FIXUPS, the default for images
//! linked for iOS 15 and later.
//!
//! Each fixup chain is rewritten in place to the unslid pointer that legacy
//! rebase info would have left in the file, and bind slots are cleared, so the
//! rest of the loader treats both formats alike.

const DYLD_CHAINED_IMPORT: u32 = 1;
const DYLD_CHAINED_IMPORT_ADDEND: u32 = 2;
const DYLD_CHAINED_IMPORT_ADDEND64: u32 = 3;
const DYLD_CHAINED_PTR_ARM64E: u16 = 1;
const DYLD_CHAINED_PTR_64: u16 = 2;
const DYLD_CHAINED_PTR_64_OFFSET: u16 = 6;
const DYLD_CHAINED_PTR_ARM64E_USERLAND: u16 = 9;
const DYLD_CHAINED_PTR_ARM64E_USERLAND24: u16 = 12;
const DYLD_CHAINED_PTR_START_NONE: u16 = 0xffff;
const DYLD_CHAINED_PTR_START_MULTI: u16 = 0x8000;
const DYLD_CHAINED_PTR_START_LAST: u16 = 0x8000;
const MAX_FIXUPS: usize = 4_000_000;

#[derive(Debug, PartialEq, Eq)]
pub struct Bind<'a> {
    pub slot: u64,
    pub name: &'a str,
    /// Library ordinal as in legacy bind info: positive for a dependency,
    /// 0 for the image itself, -1 main executable, -2 flat, -3 weak lookup.
    pub ordinal: i64,
    pub addend: i64,
    pub weak: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Fixups<'a> {
    /// Slots that now hold an unslid pointer into the image.
    pub rebases: Vec<u64>,
    pub binds: Vec<Bind<'a>>,
}

struct Import<'a> {
    name: &'a str,
    ordinal: i64,
    addend: i64,
    weak: bool,
}

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, String> {
    bytes
        .get(offset..offset.wrapping_add(2))
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| "Truncated Mach-O chained fixups.".into())
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, String> {
    bytes
        .get(offset..offset.wrapping_add(4))
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .ok_or_else(|| "Truncated Mach-O chained fixups.".into())
}

fn u64_at(bytes: &[u8], offset: usize) -> Result<u64, String> {
    bytes
        .get(offset..offset.wrapping_add(8))
        .map(|b| u64::from_le_bytes(b.try_into().unwrap()))
        .ok_or_else(|| "Truncated Mach-O chained fixups.".into())
}

fn bits(value: u64, start: u32, width: u32) -> u64 {
    (value >> start) & ((1 << width) - 1)
}

fn sign_extend(value: u64, width: u32) -> i64 {
    ((value << (64 - width)) as i64) >> (64 - width)
}

fn imports(blob: &[u8]) -> Result<Vec<Import<'_>>, String> {
    let imports_offset = u32_at(blob, 8)? as usize;
    let symbols_offset = u32_at(blob, 12)? as usize;
    let count = u32_at(blob, 16)? as usize;
    let format = u32_at(blob, 20)?;
    if u32_at(blob, 24)? != 0 {
        return Err("Compressed Mach-O chained fixup symbols are unsupported.".into());
    }
    if count > MAX_FIXUPS {
        return Err("Mach-O chained import count exceeds the simulator budget.".into());
    }
    let symbols = blob
        .get(symbols_offset..)
        .ok_or("Invalid Mach-O chained fixup symbol offset.")?;
    let name = |offset: u64| -> Result<&str, String> {
        let bytes = usize::try_from(offset)
            .ok()
            .and_then(|offset| symbols.get(offset..))
            .ok_or("Invalid Mach-O chained import name offset.")?;
        let end = bytes
            .iter()
            .position(|byte| *byte == 0)
            .ok_or("Unterminated Mach-O chained import name.")?;
        std::str::from_utf8(&bytes[..end]).map_err(|_| "Non-UTF-8 Mach-O chained import.".into())
    };
    let ordinal8 = |raw: u64| {
        if raw > 0xf0 {
            raw as u8 as i8 as i64
        } else {
            raw as i64
        }
    };
    let mut imports = Vec::with_capacity(count);
    for index in 0..count {
        let import = match format {
            DYLD_CHAINED_IMPORT | DYLD_CHAINED_IMPORT_ADDEND => {
                let width = if format == DYLD_CHAINED_IMPORT { 4 } else { 8 };
                let entry = imports_offset + index * width;
                let raw = u64::from(u32_at(blob, entry)?);
                Import {
                    name: name(bits(raw, 9, 23))?,
                    ordinal: ordinal8(bits(raw, 0, 8)),
                    addend: if width == 8 {
                        i64::from(u32_at(blob, entry + 4)? as i32)
                    } else {
                        0
                    },
                    weak: bits(raw, 8, 1) != 0,
                }
            }
            DYLD_CHAINED_IMPORT_ADDEND64 => {
                let entry = imports_offset + index * 16;
                let raw = u64_at(blob, entry)?;
                let ordinal = bits(raw, 0, 16);
                Import {
                    name: name(bits(raw, 32, 32))?,
                    ordinal: if ordinal > 0xfff0 {
                        ordinal as u16 as i16 as i64
                    } else {
                        ordinal as i64
                    },
                    addend: u64_at(blob, entry + 8)? as i64,
                    weak: bits(raw, 16, 1) != 0,
                }
            }
            _ => {
                return Err(format!(
                    "Unsupported Mach-O chained import format {format}."
                ));
            }
        };
        imports.push(import);
    }
    Ok(imports)
}

/// Walks every fixup chain of the image whose `__TEXT` segment starts at `base`.
/// `segments` holds the file contents of the mapped segments by address; each
/// chain entry is rewritten in place.
pub fn apply<'a>(
    blob: &'a [u8],
    base: u64,
    segments: &mut [(u64, &mut [u8])],
) -> Result<Fixups<'a>, String> {
    if u32_at(blob, 0)? != 0 {
        return Err("Unsupported Mach-O chained fixups version.".into());
    }
    let imports = imports(blob)?;
    let starts = blob
        .get(u32_at(blob, 4)? as usize..)
        .ok_or("Invalid Mach-O chained fixup starts offset.")?;
    let segment_count = u32_at(starts, 0)? as usize;
    let mut fixups = Fixups::default();
    for segment_index in 0..segment_count {
        let info_offset = u32_at(starts, 4 + segment_index * 4)? as usize;
        if info_offset == 0 {
            continue;
        }
        let info = starts
            .get(info_offset..)
            .ok_or("Invalid Mach-O chained segment offset.")?;
        let page_size = u64::from(u16_at(info, 4)?);
        let format = u16_at(info, 6)?;
        let segment_offset = u64_at(info, 8)?;
        let page_count = usize::from(u16_at(info, 20)?);
        let page_starts = |index: usize| u16_at(info, 22 + index * 2);
        for page in 0..page_count {
            let start = page_starts(page)?;
            if start == DYLD_CHAINED_PTR_START_NONE {
                continue;
            }
            let page_address = base
                .checked_add(segment_offset)
                .and_then(|address| address.checked_add(page as u64 * page_size))
                .ok_or("Mach-O chained fixup address overflow.")?;
            if start & DYLD_CHAINED_PTR_START_MULTI == 0 {
                walk(
                    page_address + u64::from(start),
                    format,
                    base,
                    &imports,
                    segments,
                    &mut fixups,
                )?;
                continue;
            }
            let mut overflow = usize::from(start & !DYLD_CHAINED_PTR_START_MULTI);
            loop {
                let start = page_starts(overflow)?;
                let offset = u64::from(start & !DYLD_CHAINED_PTR_START_LAST);
                walk(
                    page_address + offset,
                    format,
                    base,
                    &imports,
                    segments,
                    &mut fixups,
                )?;
                if start & DYLD_CHAINED_PTR_START_LAST != 0 {
                    break;
                }
                overflow += 1;
            }
        }
    }
    fixups.rebases.sort_unstable();
    Ok(fixups)
}

fn walk<'a>(
    mut slot: u64,
    format: u16,
    base: u64,
    imports: &[Import<'a>],
    segments: &mut [(u64, &mut [u8])],
    fixups: &mut Fixups<'a>,
) -> Result<(), String> {
    let arm64e = matches!(
        format,
        DYLD_CHAINED_PTR_ARM64E
            | DYLD_CHAINED_PTR_ARM64E_USERLAND
            | DYLD_CHAINED_PTR_ARM64E_USERLAND24
    );
    if !arm64e && !matches!(format, DYLD_CHAINED_PTR_64 | DYLD_CHAINED_PTR_64_OFFSET) {
        return Err(format!(
            "Unsupported Mach-O chained pointer format {format}."
        ));
    }
    let stride = if arm64e { 8 } else { 4 };
    loop {
        if fixups.rebases.len() + fixups.binds.len() >= MAX_FIXUPS {
            return Err("Mach-O chained fixup count exceeds the simulator budget.".into());
        }
        let pointer = segments
            .iter_mut()
            .find_map(|(address, bytes)| {
                let offset = usize::try_from(slot.checked_sub(*address)?).ok()?;
                bytes.get_mut(offset..offset.checked_add(8)?)
            })
            .ok_or_else(|| format!("Mach-O chained fixup at {slot:#x} is outside mapped data."))?;
        let raw = u64::from_le_bytes((*pointer).try_into().unwrap());
        let (bind, next, auth) = if arm64e {
            (
                bits(raw, 62, 1) != 0,
                bits(raw, 51, 11),
                bits(raw, 63, 1) != 0,
            )
        } else {
            (bits(raw, 63, 1) != 0, bits(raw, 51, 12), false)
        };
        let value = if bind {
            let (ordinal, addend) = if arm64e {
                let width = if format == DYLD_CHAINED_PTR_ARM64E_USERLAND24 {
                    24
                } else {
                    16
                };
                let addend = if auth {
                    0
                } else {
                    sign_extend(bits(raw, 32, 19), 19)
                };
                (bits(raw, 0, width), addend)
            } else {
                (bits(raw, 0, 24), bits(raw, 24, 8) as i64)
            };
            let import = imports
                .get(ordinal as usize)
                .ok_or("Mach-O chained bind refers to a missing import.")?;
            fixups.binds.push(Bind {
                slot,
                name: import.name,
                ordinal: import.ordinal,
                addend: import.addend.wrapping_add(addend),
                weak: import.weak,
            });
            0
        } else {
            let target = match format {
                DYLD_CHAINED_PTR_64 => bits(raw, 0, 36) | bits(raw, 36, 8) << 56,
                DYLD_CHAINED_PTR_64_OFFSET => {
                    base.wrapping_add(bits(raw, 0, 36)) | bits(raw, 36, 8) << 56
                }
                _ if auth => base.wrapping_add(bits(raw, 0, 32)),
                DYLD_CHAINED_PTR_ARM64E => bits(raw, 0, 43) | bits(raw, 43, 8) << 56,
                _ => base.wrapping_add(bits(raw, 0, 43)) | bits(raw, 43, 8) << 56,
            };
            fixups.rebases.push(slot);
            target
        };
        pointer.copy_from_slice(&value.to_le_bytes());
        if next == 0 {
            return Ok(());
        }
        slot = slot
            .checked_add(next * stride)
            .ok_or("Mach-O chained fixup address overflow.")?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a fixups blob with one segment of one 0x4000-byte page.
    fn blob(format: u16, import_format: u32, imports: &[u8], page_starts: &[u16]) -> Vec<u8> {
        blob_pages(
            format,
            import_format,
            imports,
            page_starts,
            page_starts.len(),
        )
    }

    fn blob_pages(
        format: u16,
        import_format: u32,
        imports: &[u8],
        page_starts: &[u16],
        pages: usize,
    ) -> Vec<u8> {
        let mut blob = vec![0; 28];
        // starts_in_image: one segment at offset 8 from its start.
        let starts = blob.len();
        blob.extend_from_slice(&1_u32.to_le_bytes());
        blob.extend_from_slice(&8_u32.to_le_bytes());
        let info = blob.len();
        let size = 22 + page_starts.len() * 2;
        blob.extend_from_slice(&(size as u32).to_le_bytes());
        blob.extend_from_slice(&0x4000_u16.to_le_bytes());
        blob.extend_from_slice(&format.to_le_bytes());
        blob.extend_from_slice(&0x4000_u64.to_le_bytes()); // segment_offset
        blob.extend_from_slice(&0_u32.to_le_bytes()); // max_valid_pointer
        blob.extend_from_slice(&(pages as u16).to_le_bytes());
        for start in page_starts {
            blob.extend_from_slice(&start.to_le_bytes());
        }
        assert_eq!(blob.len(), info + size);
        while !blob.len().is_multiple_of(8) {
            blob.push(0);
        }
        let imports_offset = blob.len();
        blob.extend_from_slice(imports);
        let symbols_offset = blob.len();
        blob.extend_from_slice(b"\0_first\0_second\0");
        let count = imports.len()
            / if import_format == 1 {
                4
            } else if import_format == 2 {
                8
            } else {
                16
            };
        for (offset, value) in [
            starts as u32,
            imports_offset as u32,
            symbols_offset as u32,
            count as u32,
            import_format,
        ]
        .into_iter()
        .enumerate()
        {
            blob[4 + offset * 4..8 + offset * 4].copy_from_slice(&value.to_le_bytes());
        }
        blob
    }

    fn import(name_offset: u32, ordinal: u8, weak: bool) -> [u8; 4] {
        (name_offset << 9 | u32::from(weak) << 8 | u32::from(ordinal)).to_le_bytes()
    }

    fn page(entries: &[(usize, u64)]) -> Vec<u8> {
        let mut bytes = vec![0; 0x40];
        for &(offset, value) in entries {
            bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        bytes
    }

    fn read(bytes: &[u8], offset: usize) -> u64 {
        u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
    }

    #[test]
    fn walks_ptr_64_offset_rebases_and_binds() {
        let mut imports = import(1, 2, false).to_vec();
        imports.extend(import(8, 0xfe, true));
        let blob = blob(
            DYLD_CHAINED_PTR_64_OFFSET,
            DYLD_CHAINED_IMPORT,
            &imports,
            &[0x10],
        );
        // A rebase with high8, then a bind with an inline addend, then a bind ending the chain.
        let mut data = page(&[
            (0x10, 0x1234 | 0xab << 36 | 2 << 51),
            (0x18, 1 << 63 | 4 << 24 | 2 << 51),
            (0x20, 1 << 63 | 1),
        ]);
        let base = 0x1_0000_0000;
        let fixups = apply(&blob, base, &mut [(base + 0x4000, &mut data)]).unwrap();
        assert_eq!(fixups.rebases, [base + 0x4010]);
        assert_eq!(
            fixups.binds,
            [
                Bind {
                    slot: base + 0x4018,
                    name: "_first",
                    ordinal: 2,
                    addend: 4,
                    weak: false
                },
                Bind {
                    slot: base + 0x4020,
                    name: "_second",
                    ordinal: -2,
                    addend: 0,
                    weak: true
                },
            ]
        );
        assert_eq!(read(&data, 0x10), (base + 0x1234) | 0xab << 56);
        assert_eq!(read(&data, 0x18), 0);
        assert_eq!(read(&data, 0x20), 0);
    }

    #[test]
    fn walks_ptr_64_vmaddr_rebases_with_multiple_starts_and_addend_imports() {
        let mut imports = import(1, 1, false).to_vec();
        imports.extend((-8_i32).to_le_bytes());
        // Page 0 lists starts at page_starts[2] and [3]; page 1 has none.
        let blob = blob_pages(
            DYLD_CHAINED_PTR_64,
            DYLD_CHAINED_IMPORT_ADDEND,
            &imports,
            &[
                DYLD_CHAINED_PTR_START_MULTI | 2,
                DYLD_CHAINED_PTR_START_NONE,
                0x00,
                DYLD_CHAINED_PTR_START_LAST | 0x30,
            ],
            2,
        );
        let mut data = page(&[(0x00, 0x8000), (0x30, 1 << 63)]);
        let fixups = apply(&blob, 0, &mut [(0x4000, &mut data)]).unwrap();
        assert_eq!(fixups.rebases, [0x4000]);
        assert_eq!(fixups.binds[0].addend, -8);
        assert_eq!(fixups.binds[0].slot, 0x4030);
        assert_eq!(read(&data, 0), 0x8000);
    }

    #[test]
    fn walks_arm64e_userland_auth_and_plain_pointers() {
        let mut imports = Vec::new();
        imports.extend((1_u64 << 32 | 0xffff).to_le_bytes());
        imports.extend(16_i64.to_le_bytes());
        let blob = blob(
            DYLD_CHAINED_PTR_ARM64E_USERLAND,
            DYLD_CHAINED_IMPORT_ADDEND64,
            &imports,
            &[0x08],
        );
        let mut data = page(&[
            (0x08, 1 << 63 | 0x500 | 1 << 51),                   // auth rebase
            (0x10, 0x600 | 0x12 << 43 | 1 << 51),                // plain rebase
            (0x18, 1 << 62 | ((-4_i64 as u64) & 0x7ffff) << 32), // bind with addend
        ]);
        let fixups = apply(&blob, 0x10_0000, &mut [(0x10_4000, &mut data)]).unwrap();
        assert_eq!(fixups.rebases, [0x10_4008, 0x10_4010]);
        assert_eq!(read(&data, 0x08), 0x10_0500);
        assert_eq!(read(&data, 0x10), 0x10_0600 | 0x12 << 56);
        assert_eq!(fixups.binds[0].ordinal, -1);
        assert_eq!(fixups.binds[0].addend, 12);
    }

    #[test]
    fn rejects_out_of_range_chains_and_imports() {
        let blob = blob(
            DYLD_CHAINED_PTR_64,
            DYLD_CHAINED_IMPORT,
            &import(1, 1, false),
            &[0x3c],
        );
        let mut data = page(&[]);
        assert!(apply(&blob, 0, &mut [(0x4000, &mut data)]).is_err());
        let mut data = page(&[(0x10, 1 << 63 | 5)]);
        let blob = super::tests::blob(
            DYLD_CHAINED_PTR_64,
            DYLD_CHAINED_IMPORT,
            &import(1, 1, false),
            &[0x10],
        );
        assert!(apply(&blob, 0, &mut [(0x4000, &mut data)]).is_err());
        let blob = super::tests::blob(5, DYLD_CHAINED_IMPORT, &import(1, 1, false), &[0x10]);
        assert!(apply(&blob, 0, &mut [(0x4000, &mut data)]).is_err());
    }
}
