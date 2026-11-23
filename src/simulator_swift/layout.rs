//! Value types whose layout the runtime completes at first use:
//! `swift_getSingletonMetadata` for non-generic structs with resilient fields (for
//! example a `Foundation.Date?` stored property), and the `swift_initStructMetadata`
//! call their completion functions make.
//!
//! Layouts follow `Metadata.h` (`TargetSingletonMetadataInitialization`) and
//! `Metadata.cpp` (`performBasicLayout`, `swift_initStructMetadataImpl`).

use super::{Outcome, SwiftCall, SwiftHost, SwiftState};

const GET_SINGLETON: &str = "_swift_getSingletonMetadata";
const INIT_STRUCT: &str = "_swift_initStructMetadata";

const CONTEXT_KIND_MASK: u32 = 0x1f;
const CONTEXT_STRUCT: u32 = 17;
const CONTEXT_ENUM: u32 = 18;
/// `TypeContextDescriptorFlags::MetadataInitialization` in the kind-specific flags.
const INITIALIZATION_SHIFT: u32 = 16;
const INITIALIZATION_MASK: u32 = 3;
const SINGLETON_INITIALIZATION: u32 = 1;
const CONTEXT_GENERIC: u32 = 0x80;
/// Struct and enum descriptors are 28 bytes before their trailing objects.
const VALUE_DESCRIPTOR_BYTES: u64 = 28;

// Value witness table: size, stride, flags, and extra inhabitants follow the
// eight functions.
const VWT_SIZE: u64 = 64;
const VWT_STRIDE: u64 = 72;
const VWT_FLAGS: u64 = 80;
const VWT_EXTRA_INHABITANTS: u64 = 84;
const VW_ALIGN_MASK: u32 = 0xff;
const VW_NON_POD: u32 = 0x1_0000;
const VW_NON_INLINE: u32 = 0x2_0000;
const VW_NON_BITWISE_TAKABLE: u32 = 0x10_0000;
/// The bytes of an existential's inline value buffer.
const BUFFER_BYTES: u64 = 24;
const MAX_FIELDS: u64 = 4096;

pub fn call(_state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    Some(match call.name {
        GET_SINGLETON => get_singleton(call),
        INIT_STRUCT => init_struct(call).map(|()| Outcome::Return),
        _ => return None,
    })
}

fn read_u32(host: &dyn SwiftHost, address: u64) -> Result<u32, String> {
    host.read(address, 4)
        .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
        .ok_or_else(|| format!("Swift metadata read outside mapped memory at {address:#x}."))
}

fn relative(host: &dyn SwiftHost, address: u64) -> Result<u64, String> {
    let offset = read_u32(host, address)? as i32;
    Ok(if offset == 0 {
        0
    } else {
        address.wrapping_add_signed(offset.into())
    })
}

/// `swift_getSingletonMetadata(request, descriptor)`: returns the cached metadata,
/// or runs the descriptor's completion function on its incomplete metadata first.
fn get_singleton(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let descriptor = call.x[1];
    let host = &*call.host;
    let flags = read_u32(host, descriptor)?;
    let kind = flags & CONTEXT_KIND_MASK;
    if !matches!(kind, CONTEXT_STRUCT | CONTEXT_ENUM) || flags & CONTEXT_GENERIC != 0 {
        return Err(format!(
            "swift_getSingletonMetadata for context kind {kind} (flags {flags:#x}) is unsupported."
        ));
    }
    if (flags >> INITIALIZATION_SHIFT) & INITIALIZATION_MASK != SINGLETON_INITIALIZATION {
        return Err(format!(
            "Swift type descriptor at {descriptor:#x} has no singleton metadata initialization."
        ));
    }
    let initialization = descriptor + VALUE_DESCRIPTOR_BYTES;
    let cache = relative(host, initialization)?;
    let metadata = host.read_u64(cache)?;
    if metadata != 0 {
        [call.x[0], call.x[1]] = [metadata, 0];
        return Ok(Outcome::Return);
    }
    let metadata = relative(host, initialization + 4)?;
    let completion = relative(host, initialization + 8)?;
    if metadata == 0 || completion == 0 {
        return Err(format!(
            "Swift type descriptor at {descriptor:#x} lacks incomplete metadata or a completion function."
        ));
    }
    Ok(Outcome::Call {
        target: completion,
        args: vec![metadata, 0, 0],
        context: None,
        resume: finish_singleton,
        data: vec![cache, metadata],
    })
}

/// Stores the completed metadata in the descriptor's cache.
fn finish_singleton(
    _: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let [cache, metadata] = [data[0], data[1]];
    if call.x[0] != 0 {
        return Err(format!(
            "Swift metadata {metadata:#x} depends on incomplete metadata {:#x}.",
            call.x[0]
        ));
    }
    call.host.write_u64(cache, metadata)?;
    [call.x[0], call.x[1]] = [metadata, 0];
    Ok(Outcome::Return)
}

/// The layout of one field, as its `TypeLayout` (the tail of its value witnesses).
struct FieldLayout {
    size: u64,
    flags: u32,
    extra_inhabitants: u32,
}

/// Lays out fields in order, as `performBasicLayout` does. Returns the field
/// offsets, then size, stride, flags, and extra inhabitants.
fn basic_layout(fields: &[FieldLayout]) -> (Vec<u32>, [u64; 2], u32, u32) {
    let mut size = 0_u64;
    let mut align_mask = 0_u64;
    let mut pod = true;
    let mut bitwise_takable = true;
    let mut extra_inhabitants = 0;
    let mut offsets = Vec::with_capacity(fields.len());
    for field in fields {
        let field_mask = u64::from(field.flags & VW_ALIGN_MASK);
        let offset = (size + field_mask) & !field_mask;
        offsets.push(offset as u32);
        size = offset + field.size;
        align_mask = align_mask.max(field_mask);
        pod &= field.flags & VW_NON_POD == 0;
        bitwise_takable &= field.flags & VW_NON_BITWISE_TAKABLE == 0;
        extra_inhabitants = extra_inhabitants.max(field.extra_inhabitants);
    }
    let stride = ((size + align_mask) & !align_mask).max(1);
    let mut flags = align_mask as u32;
    if !pod {
        flags |= VW_NON_POD;
    }
    if !bitwise_takable {
        flags |= VW_NON_BITWISE_TAKABLE;
    }
    if size > BUFFER_BYTES || align_mask > 7 || !bitwise_takable {
        flags |= VW_NON_INLINE;
    }
    (offsets, [size, stride], flags, extra_inhabitants)
}

/// `swift_initStructMetadata(metadata, layoutFlags, numFields, fieldTypes,
/// fieldOffsets)`: lays out the fields from their type layouts, stores the offsets,
/// and completes the value witness table in place.
fn init_struct(call: &mut SwiftCall<'_>) -> Result<(), String> {
    let [metadata, _, count, types, offsets] =
        [call.x[0], call.x[1], call.x[2], call.x[3], call.x[4]];
    if count > MAX_FIELDS {
        return Err(format!(
            "Swift struct with {count} fields exceeds the budget."
        ));
    }
    let host = &mut *call.host;
    let mut fields = Vec::new();
    for index in 0..count {
        let layout = host.read_u64(types + 8 * index)?;
        fields.push(FieldLayout {
            size: host.read_u64(layout)?,
            flags: read_u32(host, layout + 16)?,
            extra_inhabitants: read_u32(host, layout + 20)?,
        });
    }
    let (field_offsets, [size, stride], flags, extra_inhabitants) = basic_layout(&fields);
    for (index, offset) in field_offsets.iter().enumerate() {
        host.write(offsets + 4 * index as u64, &offset.to_le_bytes())?;
    }
    let table = host.read_u64(metadata - 8)?;
    host.write_u64(table + VWT_SIZE, size)?;
    host.write_u64(table + VWT_STRIDE, stride)?;
    host.write(table + VWT_FLAGS, &flags.to_le_bytes())?;
    host.write(
        table + VWT_EXTRA_INHABITANTS,
        &extra_inhabitants.to_le_bytes(),
    )
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::*;

    #[test]
    fn struct_layout_aligns_fields_and_combines_flags() {
        let field = |size, flags, extra_inhabitants| FieldLayout {
            size,
            flags,
            extra_inhabitants,
        };
        // Bool, String, Int?, Date? (9 bytes, align 8).
        let (offsets, [size, stride], flags, extra) = basic_layout(&[
            field(1, 0, 254),
            field(16, 7 | VW_NON_POD, 0x7fff_ffff),
            field(9, 7, 0),
            field(9, 7, 0),
        ]);
        assert_eq!(offsets, [0, 8, 24, 40]);
        assert_eq!([size, stride], [49, 56]);
        assert_eq!(flags, 7 | VW_NON_POD | VW_NON_INLINE);
        assert_eq!(extra, 0x7fff_ffff);
        let (_, [size, stride], flags, _) = basic_layout(&[]);
        assert_eq!([size, stride, u64::from(flags)], [0, 1, 0]);
    }

    #[test]
    fn singleton_metadata_runs_the_completion_function_once() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let base = TEST_HEAP_BASE + 0x8000;
        let descriptor = base;
        let cache = base + 0x100;
        let metadata = base + 0x200;
        let completion = 0xc0de;
        host.write(descriptor, &(0x0001_0051_u32).to_le_bytes())
            .unwrap();
        let rel = |from: u64, to: u64| (to.wrapping_sub(from) as u32).to_le_bytes();
        host.write(descriptor + 28, &rel(descriptor + 28, cache))
            .unwrap();
        host.write(descriptor + 32, &rel(descriptor + 32, metadata))
            .unwrap();
        host.write(descriptor + 36, &rel(descriptor + 36, completion))
            .unwrap();

        let mut completions = 0;
        let mut x = [0; 32];
        x[1] = descriptor;
        run_guest(
            &mut state,
            &mut host,
            GET_SINGLETON,
            &mut x,
            &mut |pc, x, _| {
                assert_eq!([pc, x[0]], [completion, metadata]);
                completions += 1;
                x[0] = 0;
            },
        )
        .unwrap();
        assert_eq!([x[0], x[1]], [metadata, 0]);
        assert_eq!(host.read_u64(cache).unwrap(), metadata);
        let mut x = [0; 32];
        x[1] = descriptor;
        run_guest(
            &mut state,
            &mut host,
            GET_SINGLETON,
            &mut x,
            &mut |_, _, _| panic!("completed twice"),
        )
        .unwrap();
        assert_eq!(x[0], metadata);
        assert_eq!(completions, 1);
    }

    #[test]
    fn init_struct_metadata_fills_offsets_and_value_witnesses() {
        let base = TEST_HEAP_BASE + 0x8000;
        let (table, metadata, types, offsets) = (base, base + 0x80, base + 0x100, base + 0x180);
        let layouts = [base + 0x200, base + 0x220];
        let (result, _, _, host) = run(
            INIT_STRUCT,
            &[metadata, 0x100, 2, types, offsets],
            |_, host| {
                host.write_u64(metadata - 8, table).unwrap();
                for (index, (&layout, (size, flags))) in
                    layouts.iter().zip([(1_u64, 0_u32), (8, 7)]).enumerate()
                {
                    host.write_u64(types + 8 * index as u64, layout).unwrap();
                    host.write_u64(layout, size).unwrap();
                    host.write(layout + 16, &flags.to_le_bytes()).unwrap();
                }
            },
        );
        result.unwrap();
        assert_eq!(host.read(offsets, 8).unwrap(), [0, 0, 0, 0, 8, 0, 0, 0]);
        assert_eq!(host.read_u64(table + VWT_SIZE).unwrap(), 16);
        assert_eq!(host.read_u64(table + VWT_STRIDE).unwrap(), 16);
        assert_eq!(read_u32(&host, table + VWT_FLAGS).unwrap(), 7);
    }
}
