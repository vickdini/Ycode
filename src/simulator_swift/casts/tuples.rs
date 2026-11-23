//! Tuple type metadata and its value witnesses, for mangled names such as `(Key, Value)`
//! that `Dictionary(dictionaryLiteral:)` callers instantiate.
//!
//! `TargetTupleTypeMetadata` (include/swift/ABI/Metadata.h) is the kind, the element
//! count, a labels string, then one `{ type, offset }` pair per element. Elements
//! are laid out in order at their alignment, as `swift_getTupleTypeMetadata` does.
//! The value witnesses apply each element's own witness at its offset.

use super::*;

pub(super) const KIND_TUPLE: u64 = 0x301;
/// Kind, element count, and labels before the elements.
const TUPLE_HEADER: u64 = 24;
const TUPLE_ELEMENT: u64 = 16;

const VWT_ASSIGN_COPY: u64 = 24;
const VWT_ASSIGN_TAKE: u64 = 40;

pub(super) const TUPLE_WITNESSES: [&str; 8] = [
    "__ycode_swift_tuple_initializeBufferWithCopyOfBuffer",
    "__ycode_swift_tuple_destroy",
    "__ycode_swift_tuple_initializeWithCopy",
    "__ycode_swift_tuple_assignWithCopy",
    "__ycode_swift_tuple_initializeWithTake",
    "__ycode_swift_tuple_assignWithTake",
    "__ycode_swift_tuple_getEnumTagSinglePayload",
    "__ycode_swift_tuple_storeEnumTagSinglePayload",
];

/// Returns the unique tuple metadata for `elements`, creating it once.
pub(super) fn tuple_metadata(
    casts: &mut State,
    host: &mut dyn SwiftHost,
    elements: &[u64],
) -> Result<u64, String> {
    if let Some(&metadata) = casts.tuples.get(elements) {
        return Ok(metadata);
    }
    if elements.len() > 64 {
        return Err("Swift tuple has too many elements.".into());
    }
    let mut offsets = Vec::with_capacity(elements.len());
    let mut size = 0;
    let mut align_mask = 0;
    let mut flags = 0;
    let mut extra_inhabitants = 0;
    for &element in elements {
        let witnesses = Witnesses::of(host, element)?;
        let mask = witnesses.align_mask();
        size = (size + mask) & !mask;
        offsets.push(size);
        size += witnesses.size;
        align_mask = align_mask.max(mask);
        flags |= witnesses.flags & (VW_NON_POD | VW_NON_BITWISE_TAKABLE);
        extra_inhabitants = extra_inhabitants.max(witnesses.extra_inhabitants);
    }
    let stride = ((size + align_mask) & !align_mask).max(1);
    flags |= align_mask as u32;
    if size > BUFFER_BYTES || align_mask > 7 || flags & VW_NON_BITWISE_TAKABLE != 0 {
        flags |= VW_NON_INLINE;
    }

    let table = host.alloc(VWT_BYTES)?;
    for (index, name) in TUPLE_WITNESSES.iter().enumerate() {
        host.write_u64(table + 8 * index as u64, casts.stub(name)?)?;
    }
    host.write_u64(table + VWT_SIZE, size)?;
    host.write_u64(table + VWT_STRIDE, stride)?;
    host.write(table + VWT_FLAGS, &flags.to_le_bytes())?;
    host.write(
        table + VWT_EXTRA_INHABITANTS,
        &extra_inhabitants.to_le_bytes(),
    )?;

    let full = host.alloc(8 + (TUPLE_HEADER + TUPLE_ELEMENT * elements.len() as u64) as usize)?;
    let metadata = full + 8;
    host.write_u64(full, table)?;
    host.write_u64(metadata, KIND_TUPLE)?;
    host.write_u64(metadata + 8, elements.len() as u64)?;
    // No labels.
    host.write_u64(metadata + 16, 0)?;
    for (index, (&element, &offset)) in elements.iter().zip(&offsets).enumerate() {
        let entry = metadata + TUPLE_HEADER + TUPLE_ELEMENT * index as u64;
        host.write_u64(entry, element)?;
        host.write_u64(entry + 8, offset)?;
    }
    casts.tuples.insert(elements.to_vec(), metadata);
    Ok(metadata)
}

/// The `(type, offset)` of each element of tuple metadata.
pub(super) fn tuple_elements(
    host: &dyn SwiftHost,
    metadata: u64,
) -> Result<Vec<(u64, u64)>, String> {
    let count = host.read_u64(metadata + 8)?;
    if count > 64 {
        return Err("Swift tuple metadata has too many elements.".into());
    }
    (0..count)
        .map(|index| {
            let entry = metadata + TUPLE_HEADER + TUPLE_ELEMENT * index;
            Ok((host.read_u64(entry)?, host.read_u64(entry + 8)?))
        })
        .collect()
}

pub(super) fn tuple_witness(
    casts: &mut State,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let name = call.name;
    let x = *call.x;
    let host = &mut *call.host;
    let index = TUPLE_WITNESSES
        .iter()
        .position(|witness| *witness == name)
        .ok_or("Unknown tuple value witness.")?;
    // `self` metadata is the last argument.
    let metadata = match index {
        1 => x[1],
        6 => x[2],
        7 => x[3],
        _ => x[2],
    };
    let elements = tuple_elements(host, metadata)?;
    let own = Witnesses::of(host, metadata)?;
    let per_element = |offset: u64, dest: u64, src: u64| -> Result<Vec<Step>, String> {
        elements
            .iter()
            .map(|&(element, at)| {
                let function = Witnesses::of(host, element)?.function(host, offset)?;
                let args = if src == 0 {
                    vec![dest + at, element]
                } else {
                    vec![dest + at, src + at, element]
                };
                Ok(Step::call(function, args))
            })
            .collect()
    };
    match index {
        // initializeBufferWithCopyOfBuffer
        0 => {
            let [dest, src] = [x[0], x[1]];
            if own.inline() {
                let steps = per_element(VWT_INIT_COPY, dest, src)?;
                return run(casts, call, steps, Finish::Value(dest));
            }
            let boxed = host.read_u64(src)?;
            host.write_u64(dest, boxed)?;
            let retain = casts.stub(SWIFT_RETAIN)?;
            let value = boxed + own.box_offset();
            run(
                casts,
                call,
                vec![Step::call(retain, vec![boxed])],
                Finish::Value(value),
            )
        }
        // destroy
        1 => {
            let steps = per_element(VWT_DESTROY, x[0], 0)?;
            run(casts, call, steps, Finish::Value(0))
        }
        // initializeWithCopy, assignWithCopy, assignWithTake
        2 | 3 | 5 => {
            let offset = [0, 0, VWT_INIT_COPY, VWT_ASSIGN_COPY, 0, VWT_ASSIGN_TAKE][index];
            let steps = per_element(offset, x[0], x[1])?;
            run(casts, call, steps, Finish::Value(x[0]))
        }
        // initializeWithTake
        4 => {
            if own.bitwise_takable() {
                copy(host, x[0], x[1], own.size)?;
                call.x[0] = x[0];
                return Ok(Outcome::Return);
            }
            let steps = per_element(VWT_INIT_TAKE, x[0], x[1])?;
            run(casts, call, steps, Finish::Value(x[0]))
        }
        // getEnumTagSinglePayload and storeEnumTagSinglePayload use the extra
        // inhabitants of the element that has the most.
        _ => {
            let store = index == 7;
            let empty_cases = (if store { x[2] } else { x[1] }) & 0xffff_ffff;
            if empty_cases == 0 {
                call.x[0] = 0;
                return Ok(Outcome::Return);
            }
            if empty_cases > u64::from(own.extra_inhabitants) {
                return Err(
                    "Swift enums with more empty cases than a tuple's extra inhabitants are unsupported."
                        .into(),
                );
            }
            let mut best = None;
            for &(element, at) in &elements {
                let witnesses = Witnesses::of(host, element)?;
                if witnesses.extra_inhabitants == own.extra_inhabitants {
                    best = Some((element, at, witnesses));
                    break;
                }
            }
            let (element, at, witnesses) = best.ok_or("Swift tuple has no extra inhabitants.")?;
            if store {
                let function = witnesses.function(host, VWT_STORE_TAG)?;
                let step = Step::call(function, vec![x[0] + at, x[1], empty_cases, element]);
                run(casts, call, vec![step], Finish::Value(0))
            } else {
                let function = witnesses.function(host, VWT_GET_TAG)?;
                let step = Step::Call {
                    target: function,
                    args: vec![x[0] + at, empty_cases, element],
                    into: 0,
                    store: 0,
                };
                run(casts, call, vec![step], Finish::U32Result)
            }
        }
    }
}
