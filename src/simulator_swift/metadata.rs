//! Runtime initialization of type metadata the compiler could not lay out
//! statically: `swift_getSingletonMetadata`, `swift_updateClassMetadata2`, and
//! `swift_initStructMetadata`.
//!
//! A type whose layout depends on a resilient type from another module (for example
//! a class with a stored `URL`) is emitted with "singleton metadata
//! initialization": its accessor calls `swift_getSingletonMetadata`, which runs the
//! descriptor's completion function once and publishes the result in the
//! descriptor's initialization cache. For a class, the completion function computes
//! the field layouts and calls `swift_updateClassMetadata2`, which lays out the
//! fields, writes the field offset vector and the field offset globals the
//! Objective-C ivars point at, and records the instance size in the metadata and in
//! the class's `class_ro_t`. A struct's completion function (for example for a
//! struct with a `Foundation.Date?` stored property) calls
//! `swift_initStructMetadata`, which lays out its fields as `performBasicLayout`
//! does and completes its value witness table in place.
//!
//! This follows `stdlib/public/runtime/Metadata.cpp` for non-generic types without
//! resilient superclasses on an Objective-C runtime that provides
//! `_objc_realizeClassFromSwift`. The simulator's Objective-C runtime reads the
//! instance size from `class_ro_t` when it allocates, so realizing the class needs
//! no further step.

use std::collections::{BTreeMap, BTreeSet};

use super::runtime::{
    POINTER_EXTRA_INHABITANTS, REFERENCE_VWT_FLAGS, RELEASE, RETAIN, VWT_BYTES, VWT_FLAGS_OFFSET,
    VWT_SIZE_OFFSET, pointer_enum_tag, refcount_ops, store_pointer_enum_tag,
};
use super::{Outcome, SwiftCall, SwiftData, SwiftHost, SwiftState};

/// Value witnesses of `() -> ()` (`$syycWV`), which the compiler uses for every
/// escaping Swift closure: a function pointer and a retained native context.
const FUNCTION_WITNESSES: [&str; 8] = [
    "_$syycWV.initializeBufferWithCopyOfBuffer",
    "_$syycWV.destroy",
    "_$syycWV.initializeWithCopy",
    "_$syycWV.assignWithCopy",
    "_$syycWV.initializeWithTake",
    "_$syycWV.assignWithTake",
    "_$syycWV.getEnumTagSinglePayload",
    "_$syycWV.storeEnumTagSinglePayload",
];
const FUNCTION_SIZE: u64 = 16;

/// `ContextDescriptorKind` values, in the low five bits of the descriptor flags.
const KIND_CLASS: u32 = 16;
const KIND_STRUCT: u32 = 17;
const KIND_ENUM: u32 = 18;
/// `ContextDescriptorFlags::isGeneric`.
const FLAG_GENERIC: u32 = 0x80;
/// `TypeContextDescriptorFlags`: the metadata initialization kind in the low two
/// kind-specific bits, and `Class_HasResilientSuperclass`.
const INITIALIZATION_SHIFT: u32 = 16;
const SINGLETON_INITIALIZATION: u32 = 1;
const HAS_RESILIENT_SUPERCLASS: u32 = 1 << (16 + 13);

/// Size of the fixed part of a class descriptor (flags through
/// `FieldOffsetVectorOffset`) and of a struct or enum descriptor.
const CLASS_DESCRIPTOR_SIZE: u64 = 44;
const VALUE_DESCRIPTOR_SIZE: u64 = 28;

/// `MetadataState::Complete` and `LayoutComplete`.
const STATE_COMPLETE: u64 = 0;
const STATE_LAYOUT_COMPLETE: u64 = 0x3f;

/// Class metadata offsets from its address point (Objective-C interop, arm64).
const CLASS_VWT: i64 = -8;
const CLASS_SUPERCLASS: u64 = 8;
const CLASS_DATA: u64 = 32;
const CLASS_FLAGS: u64 = 40;
const CLASS_INSTANCE_SIZE: u64 = 48;
const CLASS_INSTANCE_ALIGN_MASK: u64 = 52;
/// `ClassFlags::UsesSwiftRefcounting`.
const USES_SWIFT_REFCOUNTING: u32 = 2;
/// `SWIFT_CLASS_IS_SWIFT_MASK` for the stable Objective-C ABI.
const CLASS_IS_SWIFT: u64 = 2;
const RO_POINTER_MASK: u64 = 0x0000_7fff_ffff_fff8;

/// `class_ro_t` offsets (64-bit).
const RO_INSTANCE_START: u64 = 4;
const RO_INSTANCE_SIZE: u64 = 8;
const RO_IVARS: u64 = 48;
/// `ivar_t`: offset pointer, name, type, log2 alignment, size.
const IVAR_ENTRY_SIZE: u64 = 32;
const IVAR_OFFSET: u64 = 0;
const IVAR_LOG2_ALIGNMENT: u64 = 24;
const IVAR_SIZE: u64 = 28;

/// A `TypeLayout`: size, stride, flags (alignment mask in the low byte), extra
/// inhabitants.
const LAYOUT_FLAGS: u64 = 16;
const ALIGNMENT_MASK: u32 = 0xff;

/// `getInitialLayoutForHeapObject`: the 16-byte header, 8-byte aligned.
const HEAP_HEADER_SIZE: u64 = 16;
const HEAP_HEADER_ALIGN_MASK: u64 = 7;
/// `malloc` alignment, which layout after an Objective-C superclass assumes.
const OBJC_ALIGN_MASK: u64 = 15;

const ROOT_SWIFT_CLASS: &[u8] = b"_TtCs12_SwiftObject";

/// `ValueWitnessFlags` beyond the alignment mask.
const VW_NON_POD: u32 = 0x1_0000;
const VW_NON_INLINE: u32 = 0x2_0000;
const VW_NON_BITWISE_TAKABLE: u32 = 0x10_0000;
/// The bytes of an existential's inline value buffer.
const BUFFER_BYTES: u64 = 24;
const MAX_FIELDS: u64 = 4096;

#[derive(Default)]
pub struct State {
    /// Descriptors whose completion function is running.
    initializing: BTreeSet<u64>,
    /// Instantiated generic metadata by descriptor and key arguments, with
    /// whether its completion function has finished.
    generic: BTreeMap<(u64, Vec<u64>), (u64, bool)>,
}

pub fn install(_state: &mut SwiftState, data: &mut SwiftData) {
    let table = data.symbol("_$syycWV", VWT_BYTES);
    for (index, witness) in FUNCTION_WITNESSES.iter().enumerate() {
        let stub = data.stub(witness);
        data.set_u64(table + index as u64 * 8, stub);
    }
    data.set_u64(table + VWT_SIZE_OFFSET, FUNCTION_SIZE);
    data.set_u64(table + VWT_SIZE_OFFSET + 8, FUNCTION_SIZE);
    // Pointer aligned, not POD, stored inline, bitwise takable.
    data.set_u32(table + VWT_FLAGS_OFFSET, REFERENCE_VWT_FLAGS);
    data.set_u32(table + VWT_FLAGS_OFFSET + 4, POINTER_EXTRA_INHABITANTS);
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    if let Some(index) = FUNCTION_WITNESSES.iter().position(|w| *w == call.name) {
        return Some(function_witness(state, call, index));
    }
    Some(match call.name {
        "_swift_getSingletonMetadata" => get_singleton_metadata(state, call),
        "_swift_getGenericMetadata" => get_generic_metadata(state, call),
        "_swift_allocateGenericValueMetadata" => allocate_generic_value_metadata(call),
        "_swift_allocateGenericClassMetadata" => allocate_generic_class_metadata(state, call),
        "_swift_initClassMetadata2" | "_swift_initClassMetadata" => init_class_metadata(call),
        "_swift_checkMetadataState" => {
            // Metadata the guest holds is complete once it has it.
            call.x[0] = call.x[1];
            call.x[1] = STATE_COMPLETE;
            Ok(Outcome::Return)
        }
        "_swift_getEnumTagSinglePayloadGeneric" => get_enum_tag_single_payload(call),
        "_swift_storeEnumTagSinglePayloadGeneric" => store_enum_tag_single_payload(call),
        "_swift_getEnumCaseMultiPayload" => {
            let (value, metadata) = (call.x[0], call.x[1]);
            enum_case_multi_payload(call.host, value, metadata).map(|case| {
                call.x[0] = u64::from(case);
                Outcome::Return
            })
        }
        "_swift_storeEnumTagMultiPayload" => {
            let (value, metadata, case) = (call.x[0], call.x[1], call.x[2] as u32);
            store_enum_tag_multi_payload(call.host, value, metadata, case).map(|()| Outcome::Return)
        }
        "_swift_initStructMetadata" => init_struct_metadata(call).map(|()| Outcome::Return),
        "_swift_updateClassMetadata2" | "_swift_updateClassMetadata" => {
            let [class, _flags, count, layouts, offsets] =
                [call.x[0], call.x[1], call.x[2], call.x[3], call.x[4]];
            update_class_metadata(call.host, class, count, layouts, offsets).map(|()| {
                // No dependency: the superclass is always complete here.
                call.x[0] = 0;
                call.x[1] = 0;
                Outcome::Return
            })
        }
        _ => return None,
    })
}

/// The value witnesses of a thick function: copies retain the context word.
fn function_witness(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    index: usize,
) -> Result<Outcome, String> {
    let [a, b, c] = [call.x[0], call.x[1], call.x[2]];
    let copy = |host: &mut dyn SwiftHost| -> Result<u64, String> {
        let function = host.read_u64(b)?;
        let context = host.read_u64(b + 8)?;
        host.write_u64(a, function)?;
        host.write_u64(a + 8, context)?;
        Ok(context)
    };
    match index {
        // initializeBufferWithCopyOfBuffer, initializeWithCopy
        0 | 2 => {
            let context = copy(call.host)?;
            refcount_ops(state, call, false, Some(a), &[(RETAIN, context)])
        }
        // destroy
        1 => {
            let context = call.host.read_u64(a + 8)?;
            refcount_ops(state, call, false, None, &[(RELEASE, context)])
        }
        // assignWithCopy
        3 => {
            let old = call.host.read_u64(a + 8)?;
            let new = copy(call.host)?;
            refcount_ops(
                state,
                call,
                false,
                Some(a),
                &[(RETAIN, new), (RELEASE, old)],
            )
        }
        // initializeWithTake
        4 => {
            copy(call.host)?;
            call.x[0] = a;
            Ok(Outcome::Return)
        }
        // assignWithTake
        5 => {
            let old = call.host.read_u64(a + 8)?;
            copy(call.host)?;
            refcount_ops(state, call, false, Some(a), &[(RELEASE, old)])
        }
        6 => {
            call.x[0] = u64::from(pointer_enum_tag(call.host, a, FUNCTION_SIZE, b as u32)?);
            Ok(Outcome::Return)
        }
        7 => {
            store_pointer_enum_tag(call.host, a, FUNCTION_SIZE, b as u32, c as u32)?;
            Ok(Outcome::Return)
        }
        _ => unreachable!("function value witness index {index}"),
    }
}

fn read_u32(host: &dyn SwiftHost, address: u64) -> Result<u32, String> {
    host.read(address, 4)
        .and_then(|bytes| bytes.first_chunk::<4>().copied())
        .map(u32::from_le_bytes)
        .ok_or_else(|| format!("Swift read outside mapped memory at {address:#x}."))
}

fn write_u32(host: &mut dyn SwiftHost, address: u64, value: u32) -> Result<(), String> {
    host.write(address, &value.to_le_bytes())
}

/// Resolves the 32-bit relative pointer at `address`, or `None` when it is null.
fn relative(host: &dyn SwiftHost, address: u64) -> Result<Option<u64>, String> {
    let offset = read_u32(host, address)? as i32;
    Ok((offset != 0).then(|| address.wrapping_add_signed(offset.into())))
}

/// The address of a descriptor's `SingletonMetadataInitialization` record.
fn singleton_initialization(host: &dyn SwiftHost, descriptor: u64) -> Result<u64, String> {
    let flags = read_u32(host, descriptor)?;
    if flags & FLAG_GENERIC != 0 {
        return Err(format!(
            "swift_getSingletonMetadata on generic type descriptor {descriptor:#x}."
        ));
    }
    if (flags >> INITIALIZATION_SHIFT) & 3 != SINGLETON_INITIALIZATION {
        return Err(format!(
            "Type descriptor {descriptor:#x} has no singleton metadata initialization."
        ));
    }
    match flags & 0x1f {
        KIND_CLASS if flags & HAS_RESILIENT_SUPERCLASS != 0 => Err(format!(
            "Class descriptor {descriptor:#x} has a resilient superclass, whose metadata the simulator cannot relocate."
        )),
        KIND_CLASS => Ok(descriptor + CLASS_DESCRIPTOR_SIZE),
        KIND_STRUCT | KIND_ENUM => Ok(descriptor + VALUE_DESCRIPTOR_SIZE),
        kind => Err(format!(
            "Type descriptor {descriptor:#x} has unsupported kind {kind}."
        )),
    }
}

/// `swift_getSingletonMetadata(request, descriptor)`: returns the complete metadata
/// in x0 and its state in x1, running the completion function the first time.
fn get_singleton_metadata(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
) -> Result<Outcome, String> {
    let descriptor = call.x[1];
    let init = singleton_initialization(call.host, descriptor)?;
    let cache =
        relative(call.host, init)?.ok_or("Singleton metadata initialization without a cache.")?;
    let cached = call.host.read_u64(cache)?;
    if cached != 0 {
        call.x[0] = cached;
        call.x[1] = STATE_COMPLETE;
        return Ok(Outcome::Return);
    }
    let metadata = relative(call.host, init + 4)?
        .ok_or("Singleton metadata initialization without incomplete metadata.")?;
    if read_u32(call.host, descriptor)? & 0x1f == KIND_CLASS {
        prepare_class(state, call.host, metadata)?;
    }
    if !state.metadata.initializing.insert(descriptor) {
        // A cycle through this type's own fields: hand back the metadata, whose
        // layout the caller may use, as the runtime does for a blocked request.
        call.x[0] = metadata;
        call.x[1] = STATE_LAYOUT_COMPLETE;
        return Ok(Outcome::Return);
    }
    let Some(completion) = relative(call.host, init + 8)? else {
        state.metadata.initializing.remove(&descriptor);
        call.host.write_u64(cache, metadata)?;
        call.x[0] = metadata;
        call.x[1] = STATE_COMPLETE;
        return Ok(Outcome::Return);
    };
    // `MetadataCompletionContext`: four words of private storage.
    let context = call.host.alloc(32)?;
    Ok(Outcome::Call {
        target: completion,
        args: vec![metadata, context, 0],
        context: None,
        resume: |state, call, data| {
            let [descriptor, metadata, context, cache] = [data[0], data[1], data[2], data[3]];
            state.metadata.initializing.remove(&descriptor);
            call.host.free(context)?;
            if call.x[0] != 0 {
                return Err(format!(
                    "Metadata {metadata:#x} waits on metadata {:#x}, which the simulator cannot schedule.",
                    call.x[0]
                ));
            }
            call.host.write_u64(cache, metadata)?;
            call.x[0] = metadata;
            call.x[1] = STATE_COMPLETE;
            Ok(Outcome::Return)
        },
        data: vec![descriptor, metadata, context, cache],
    })
}

/// `TypeGenericContextDescriptorHeader` after a type descriptor's fixed part:
/// the instantiation cache, the default pattern, and the generic context
/// header (parameter, requirement, and key argument counts, flags).
struct GenericHeader {
    pattern: u64,
    num_params: u64,
    num_requirements: u64,
    num_key_arguments: u64,
    /// The address just past the header.
    end: u64,
}

fn generic_header(host: &dyn SwiftHost, descriptor: u64) -> Result<GenericHeader, String> {
    let flags = read_u32(host, descriptor)?;
    if flags & FLAG_GENERIC == 0 {
        return Err(format!("Type descriptor {descriptor:#x} is not generic."));
    }
    let header = match flags & 0x1f {
        KIND_CLASS => descriptor + CLASS_DESCRIPTOR_SIZE,
        KIND_STRUCT | KIND_ENUM => descriptor + VALUE_DESCRIPTOR_SIZE,
        kind => return Err(format!("Generic type descriptor {descriptor:#x} has kind {kind}.")),
    };
    let pattern = relative(host, header + 4)?
        .ok_or_else(|| format!("Generic type descriptor {descriptor:#x} has no metadata pattern."))?;
    let counts = host
        .read(header + 8, 8)
        .ok_or("Unmapped generic context header.")?;
    let word = |index: usize| u64::from(u16::from_le_bytes([counts[2 * index], counts[2 * index + 1]]));
    if word(3) & 7 != 0 {
        return Err(format!(
            "Generic type descriptor {descriptor:#x} uses packs, values, or conditional invertible protocols, which Ycode doesn't instantiate."
        ));
    }
    Ok(GenericHeader {
        pattern,
        num_params: word(0),
        num_requirements: word(1),
        num_key_arguments: word(2),
        end: header + 16,
    })
}

/// The offset in words of the generic arguments in a type's metadata.
fn generic_argument_offset(host: &dyn SwiftHost, descriptor: u64) -> Result<u64, String> {
    if read_u32(host, descriptor)? & 0x1f != KIND_CLASS {
        // Value metadata: kind and description, then the arguments.
        return Ok(2);
    }
    let (_, positive, immediate) = class_bounds(host, descriptor)?;
    Ok(positive - immediate)
}

/// A class descriptor's metadata bounds in words: negative size, positive size,
/// and the number of immediate members.
fn class_bounds(host: &dyn SwiftHost, descriptor: u64) -> Result<(u64, u64, u64), String> {
    if read_u32(host, descriptor)? & HAS_RESILIENT_SUPERCLASS != 0 {
        return Err(format!(
            "Class descriptor {descriptor:#x} has a resilient superclass, whose metadata the simulator cannot relocate."
        ));
    }
    Ok((
        u64::from(read_u32(host, descriptor + 24)?),
        u64::from(read_u32(host, descriptor + 28)?),
        u64::from(read_u32(host, descriptor + 32)?),
    ))
}

/// `swift_getGenericMetadata(request, arguments, descriptor)`: the metadata for
/// one set of generic arguments, instantiated from the descriptor's pattern and
/// completed the first time, as `GenericCacheEntry` does.
fn get_generic_metadata(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let (arguments, descriptor) = (call.x[1], call.x[2]);
    let header = generic_header(call.host, descriptor)?;
    let mut key = Vec::with_capacity(header.num_key_arguments as usize);
    for index in 0..header.num_key_arguments.min(64) {
        key.push(call.host.read_u64(arguments + 8 * index)?);
    }
    if let Some(&(metadata, complete)) = state.metadata.generic.get(&(descriptor, key.clone())) {
        // A request during its own completion gets the metadata as laid out,
        // as the runtime answers a blocked request.
        call.x[0] = metadata;
        call.x[1] = if complete { STATE_COMPLETE } else { STATE_LAYOUT_COMPLETE };
        return Ok(Outcome::Return);
    }
    let instantiate = relative(call.host, header.pattern)?
        .ok_or("Generic metadata pattern without an instantiation function.")?;
    // The key arguments stay in guest memory for the instantiation function.
    let copied = call.host.alloc(8 * key.len().max(1))?;
    for (index, &argument) in key.iter().enumerate() {
        call.host.write_u64(copied + 8 * index as u64, argument)?;
    }
    let mut data = vec![descriptor, header.pattern, copied];
    data.extend(&key);
    Ok(Outcome::Call {
        target: instantiate,
        args: vec![descriptor, copied, header.pattern],
        context: None,
        resume: |state, call, data| {
            let [descriptor, pattern, copied] = [data[0], data[1], data[2]];
            let key = data[3..].to_vec();
            let metadata = call.x[0];
            if metadata == 0 {
                return Err(format!("Instantiating generic metadata for {descriptor:#x} returned nil."));
            }
            call.host.free(copied)?;
            state.metadata.generic.insert((descriptor, key.clone()), (metadata, false));
            let Some(completion) = relative(call.host, pattern + 4)? else {
                state.metadata.generic.insert((descriptor, key), (metadata, true));
                call.x[0] = metadata;
                call.x[1] = STATE_COMPLETE;
                return Ok(Outcome::Return);
            };
            let context = call.host.alloc(32)?;
            let mut data = vec![descriptor, metadata, context];
            data.extend(key);
            Ok(Outcome::Call {
                target: completion,
                args: vec![metadata, context, pattern],
                context: None,
                resume: |state, call, data| {
                    let [descriptor, metadata, context] = [data[0], data[1], data[2]];
                    call.host.free(context)?;
                    if call.x[0] != 0 && call.x[0] != metadata {
                        // The completion waits on another type's metadata, which
                        // the guest's own request for it completes; the runtime
                        // would retry later, and the layout is already done.
                        if super::trace_swift() {
                            eprintln!(
                                "[swift] metadata {metadata:#x} depends on {:#x}; treating it as complete",
                                call.x[0]
                            );
                        }
                    }
                    state.metadata.generic.insert((descriptor, data[3..].to_vec()), (metadata, true));
                    call.x[0] = metadata;
                    call.x[1] = STATE_COMPLETE;
                    Ok(Outcome::Return)
                },
                data,
            })
        },
        data,
    })
}

/// Copies a `GenericMetadataPartialPattern` (pattern, offset and size in words)
/// to `section`.
fn copy_partial_pattern(host: &mut dyn SwiftHost, section: u64, partial: u64) -> Result<(), String> {
    let pattern = relative(host, partial)?.ok_or("Partial metadata pattern without data.")?;
    let words = host.read(partial + 4, 4).ok_or("Unmapped partial metadata pattern.")?;
    let offset = u64::from(u16::from_le_bytes([words[0], words[1]]));
    let size = u64::from(u16::from_le_bytes([words[2], words[3]]));
    let bytes = host
        .read(pattern, (size * 8) as usize)
        .ok_or("Unmapped metadata pattern data.")?;
    host.write(section + offset * 8, &bytes)
}

/// The (offset, size) in words of a partial pattern.
fn partial_extent(host: &dyn SwiftHost, partial: u64) -> Result<(u64, u64), String> {
    let words = host.read(partial + 4, 4).ok_or("Unmapped partial metadata pattern.")?;
    Ok((
        u64::from(u16::from_le_bytes([words[0], words[1]])),
        u64::from(u16::from_le_bytes([words[2], words[3]])),
    ))
}

fn install_generic_arguments(
    host: &mut dyn SwiftHost,
    metadata: u64,
    descriptor: u64,
    arguments: u64,
) -> Result<(), String> {
    let header = generic_header(host, descriptor)?;
    let offset = generic_argument_offset(host, descriptor)?;
    for index in 0..header.num_key_arguments {
        let argument = host.read_u64(arguments + 8 * index)?;
        host.write_u64(metadata + 8 * (offset + index), argument)?;
    }
    Ok(())
}

/// `swift_allocateGenericValueMetadata(description, arguments, pattern,
/// extraDataSize)`: struct or enum metadata with a private copy of the pattern's
/// value witnesses, which the completion function then fills in.
fn allocate_generic_value_metadata(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [descriptor, arguments, pattern, extra] = [call.x[0], call.x[1], call.x[2], call.x[3]];
    let host = &mut *call.host;
    let flags = read_u32(host, pattern + 8)?;
    let kind = u64::from((flags >> 21) & 0x7ff);
    let bytes = host.alloc(24 + extra as usize)?;
    let metadata = bytes + 8;
    if flags & 1 != 0 {
        copy_partial_pattern(host, metadata + 16, pattern + 16)?;
    }
    // A relative indirectable pointer: the low bit marks an indirect one.
    let raw = read_u32(host, pattern + 12)? as i32;
    let target = (pattern + 12).wrapping_add_signed(i64::from(raw & !1));
    let witnesses = if raw & 1 != 0 { host.read_u64(target)? } else { target };
    let is_enum = read_u32(host, descriptor)? & 0x1f == KIND_ENUM;
    let table_bytes = if is_enum { VWT_BYTES + 24 } else { VWT_BYTES };
    let table = host.alloc(table_bytes)?;
    let copied = host
        .read(witnesses, table_bytes)
        .ok_or("Unmapped value witness pattern.")?;
    host.write(table, &copied)?;
    host.write_u64(bytes, table)?;
    host.write_u64(metadata, kind)?;
    host.write_u64(metadata + 8, descriptor)?;
    install_generic_arguments(host, metadata, descriptor, arguments)?;
    call.x[0] = metadata;
    Ok(Outcome::Return)
}

/// `swift_allocateGenericClassMetadata(description, arguments, pattern)`, as
/// `initializeClassMetadataFromPattern` lays it out with Objective-C interop.
fn allocate_generic_class_metadata(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [descriptor, arguments, pattern] = [call.x[0], call.x[1], call.x[2]];
    let host = &mut *call.host;
    let (negative, positive, immediate) = class_bounds(host, descriptor)?;
    let pattern_flags = read_u32(host, pattern + 8)?;
    let has_extra = pattern_flags & 1 != 0;
    let has_immediate = pattern_flags & (1 << 31) != 0;
    let mut partial = pattern + 32;
    let extra_pattern = has_extra.then(|| {
        let address = partial;
        partial += 8;
        address
    });
    let immediate_pattern = has_immediate.then_some(partial);
    let extra_words = match extra_pattern {
        Some(address) => {
            let (offset, size) = partial_extent(host, address)?;
            offset + size
        }
        None => 0,
    };
    let total = (negative + positive + extra_words) * 8;
    let bytes = host.alloc(total as usize)?;
    let metadata = bytes + negative * 8;
    let extra_data = metadata + positive * 8;
    if let Some(address) = extra_pattern {
        copy_partial_pattern(host, extra_data, address)?;
    }
    let immediate_members = metadata + (positive - immediate) * 8;
    if let Some(address) = immediate_pattern {
        copy_partial_pattern(host, immediate_members, address)?;
    }
    // Header: the heap destroyer, then the value witnesses of a reference.
    let destroy = relative(host, pattern + 12)?.unwrap_or(0);
    host.write_u64(metadata - 16, destroy)?;
    let class_flags = read_u32(host, pattern + 20)?;
    let witnesses = if class_flags & USES_SWIFT_REFCOUNTING != 0 { "_$sBoWV" } else { "_$sBOWV" };
    let table = state
        .data_symbol(witnesses)
        .ok_or("The Swift runtime has no class value witness table.")?;
    host.write_u64(metadata - 8, table)?;
    let offsets = host.read(pattern + 24, 6).ok_or("Unmapped class metadata pattern.")?;
    let half = |index: usize| u64::from(u16::from_le_bytes([offsets[2 * index], offsets[2 * index + 1]]));
    let (class_ro, metaclass_object, metaclass_ro) = (half(0), half(1), half(2));
    let metaclass = extra_data + metaclass_object * 8;
    host.write_u64(metaclass + CLASS_DATA, extra_data + metaclass_ro * 8)?;
    host.write_u64(metadata, metaclass)?;
    host.write_u64(metadata + CLASS_SUPERCLASS, 0)?;
    host.write_u64(metadata + CLASS_DATA, (extra_data + class_ro * 8) | CLASS_IS_SWIFT)?;
    write_u32(host, metadata + CLASS_FLAGS, class_flags)?;
    // Class size and address point, the descriptor, and the ivar destroyer.
    write_u32(host, metadata + 56, total as u32)?;
    write_u32(host, metadata + 60, (negative * 8) as u32)?;
    host.write_u64(metadata + 64, descriptor)?;
    let ivar_destroyer = relative(host, pattern + 16)?.unwrap_or(0);
    host.write_u64(metadata + 72, ivar_destroyer)?;
    install_generic_arguments(host, metadata, descriptor, arguments)?;
    call.x[0] = metadata;
    Ok(Outcome::Return)
}

/// The address of a class descriptor's vtable header, if it has one.
fn class_vtable(host: &dyn SwiftHost, descriptor: u64) -> Result<Option<u64>, String> {
    const HAS_VTABLE: u32 = 1 << (16 + 15);
    let flags = read_u32(host, descriptor)?;
    if flags & HAS_VTABLE == 0 {
        return Ok(None);
    }
    let mut cursor = descriptor + CLASS_DESCRIPTOR_SIZE;
    if flags & FLAG_GENERIC != 0 {
        let header = generic_header(host, descriptor)?;
        cursor = header.end + header.num_params.next_multiple_of(4) + 12 * header.num_requirements;
    }
    if flags & HAS_RESILIENT_SUPERCLASS != 0 {
        cursor += 4;
    }
    match (flags >> INITIALIZATION_SHIFT) & 3 {
        // Singleton initialization: cache, incomplete metadata, completion.
        SINGLETON_INITIALIZATION => cursor += 12,
        // Foreign initialization: the completion function.
        2 => cursor += 4,
        _ => {}
    }
    Ok(Some(cursor))
}

/// `swift_initClassMetadata2(self, flags, numFields, fieldTypes, fieldOffsets)`
/// for a generic class: gives it the root Swift class as its superclass, fills
/// its vtable from the descriptor's method implementations, and lays out its
/// fields.
fn init_class_metadata(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [class, _flags, count, layouts, offsets] = [call.x[0], call.x[1], call.x[2], call.x[3], call.x[4]];
    let host = &mut *call.host;
    let descriptor = host.read_u64(class + 64)?;
    if super::trace_swift() {
        eprintln!(
            "[swift] initClassMetadata class={class:#x} metaclass={:#x} descriptor={descriptor:#x} flags={:#x}",
            host.read_u64(class)?,
            read_u32(host, descriptor)?
        );
    }
    let superclass_type = relative(host, descriptor + 20)?;
    if superclass_type.is_some() {
        return Err(format!(
            "Generic class {class:#x} has a superclass, which Ycode doesn't instantiate yet."
        ));
    }
    let root = host
        .class_named(ROOT_SWIFT_CLASS)
        .or_else(|| host.class_named(b"NSObject"))
        .ok_or("The Swift runtime has no root class.")?;
    host.write_u64(class + CLASS_SUPERCLASS, root)?;
    let metaclass = host.read_u64(class)?;
    host.write_u64(metaclass, root)?;
    host.write_u64(metaclass + CLASS_SUPERCLASS, root)?;
    if let Some(vtable) = class_vtable(host, descriptor)? {
        let offset = u64::from(read_u32(host, vtable)?);
        let size = u64::from(read_u32(host, vtable + 4)?);
        for index in 0..size.min(MAX_FIELDS) {
            let method = vtable + 8 + index * 8;
            let implementation = relative(host, method + 4)?.unwrap_or(0);
            host.write_u64(class + (offset + index) * 8, implementation)?;
        }
    }
    // Every instantiation shares the pattern's ivar list, which is constant:
    // give this one its own, with its own offset words, as the runtime's
    // `initGenericObjCClass` does.
    let read_only = host.read_u64(class + CLASS_DATA)? & RO_POINTER_MASK;
    let ivars = host.read_u64(read_only + RO_IVARS)?;
    if ivars != 0 {
        let entries = u64::from(read_u32(host, ivars + 4)?).min(MAX_FIELDS);
        let bytes = 8 + entries * IVAR_ENTRY_SIZE;
        let list = host
            .read(ivars, bytes as usize)
            .ok_or("Unmapped generic class ivar list.")?;
        let copy = host.alloc(bytes as usize)?;
        host.write(copy, &list)?;
        let words = host.alloc(8 * entries.max(1) as usize)?;
        for index in 0..entries {
            host.write_u64(copy + 8 + index * IVAR_ENTRY_SIZE + IVAR_OFFSET, words + index * 8)?;
        }
        host.write_u64(read_only + RO_IVARS, copy)?;
    }
    update_class_metadata(host, class, count, layouts, offsets)?;
    call.x[0] = 0;
    call.x[1] = 0;
    Ok(Outcome::Return)
}

/// `getEnumTagCounts`: the tag values and bytes an enum needs beyond its
/// payload.
fn enum_tag_bytes(payload_size: u64, empty_cases: u32, payload_cases: u32) -> u64 {
    let mut tags = payload_cases;
    if empty_cases > 0 {
        if payload_size >= 4 {
            tags += 1;
        } else {
            let bits = payload_size * 8;
            tags += ((u64::from(empty_cases) + (1 << bits) - 1) >> bits) as u32;
        }
    }
    match tags {
        0 | 1 => 0,
        2..=255 => 1,
        256..=65535 => 2,
        _ => 4,
    }
}

fn load_element(host: &dyn SwiftHost, address: u64, size: u64) -> Result<u32, String> {
    let take = size.min(4) as usize;
    let bytes = host.read(address, take).ok_or("Unmapped enum value.")?;
    let mut word = [0; 4];
    word[..take].copy_from_slice(&bytes);
    Ok(u32::from_le_bytes(word))
}

fn store_element(host: &mut dyn SwiftHost, address: u64, value: u32, size: u64) -> Result<(), String> {
    let mut bytes = vec![0; size as usize];
    let take = (size as usize).min(4);
    bytes[..take].copy_from_slice(&value.to_le_bytes()[..take]);
    host.write(address, &bytes)
}

/// The payload type's size and extra inhabitants from its value witnesses.
fn payload_layout(host: &dyn SwiftHost, metadata: u64) -> Result<(u64, u32), String> {
    let table = host.read_u64(metadata - 8)?;
    Ok((host.read_u64(table + VWT_SIZE_OFFSET)?, read_u32(host, table + VWT_FLAGS_OFFSET + 4)?))
}

/// `swift_getEnumTagSinglePayloadGeneric(value, emptyCases, payloadType,
/// getExtraInhabitantTag)`.
fn get_enum_tag_single_payload(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [value, empty_cases, payload, get_tag] = [call.x[0], call.x[1], call.x[2], call.x[3]];
    let empty_cases = empty_cases as u32;
    let (size, extra_inhabitants) = payload_layout(call.host, payload)?;
    if empty_cases > extra_inhabitants {
        let bytes = enum_tag_bytes(size, empty_cases - extra_inhabitants, 1);
        let extra_tag = load_element(call.host, value + size, bytes)?;
        if extra_tag > 0 {
            let from_tag = if size >= 4 { 0 } else { (extra_tag - 1) << (size * 8) };
            let from_value = load_element(call.host, value, size)?;
            call.x[0] = u64::from((from_tag | from_value) + extra_inhabitants + 1);
            return Ok(Outcome::Return);
        }
    }
    if extra_inhabitants > 0 {
        return Ok(Outcome::Call {
            target: get_tag,
            args: vec![value, u64::from(extra_inhabitants), payload],
            context: None,
            resume: |_, call, _| {
                call.x[0] &= 0xffff_ffff;
                Ok(Outcome::Return)
            },
            data: Vec::new(),
        });
    }
    call.x[0] = 0;
    Ok(Outcome::Return)
}

/// `swift_storeEnumTagSinglePayloadGeneric(value, whichCase, emptyCases,
/// payloadType, storeExtraInhabitantTag)`.
fn store_enum_tag_single_payload(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [value, which, empty_cases, payload, store_tag] =
        [call.x[0], call.x[1], call.x[2], call.x[3], call.x[4]];
    let (which, empty_cases) = (which as u32, empty_cases as u32);
    let (size, extra_inhabitants) = payload_layout(call.host, payload)?;
    let tag_bytes = if empty_cases > extra_inhabitants {
        enum_tag_bytes(size, empty_cases - extra_inhabitants, 1)
    } else {
        0
    };
    if which <= extra_inhabitants {
        if tag_bytes != 0 {
            store_element(call.host, value + size, 0, tag_bytes)?;
        }
        if which == 0 {
            return Ok(Outcome::Return);
        }
        return Ok(Outcome::Call {
            target: store_tag,
            args: vec![value, u64::from(which), u64::from(extra_inhabitants), payload],
            context: None,
            resume: |_, _, _| Ok(Outcome::Return),
            data: Vec::new(),
        });
    }
    let case_index = which - 1 - extra_inhabitants;
    let (payload_index, tag_index) = if size >= 4 {
        (case_index, 1)
    } else {
        let bits = size * 8;
        (case_index & ((1 << bits) - 1), 1 + (case_index >> bits))
    };
    if size > 0 {
        store_element(call.host, value, payload_index, size)?;
    }
    if tag_bytes > 0 {
        store_element(call.host, value + size, tag_index, tag_bytes)?;
    }
    Ok(Outcome::Return)
}

/// An enum's payload size (stored in its metadata) and its number of payload
/// cases.
fn multi_payload_layout(host: &dyn SwiftHost, metadata: u64) -> Result<(u64, u64, u32), String> {
    let descriptor = host.read_u64(metadata + 8)?;
    let packed = read_u32(host, descriptor + 20)?;
    let payload_cases = packed & 0x00ff_ffff;
    let size_offset = u64::from(packed >> 24);
    let table = host.read_u64(metadata - 8)?;
    let total = host.read_u64(table + VWT_SIZE_OFFSET)?;
    let payload_size = if size_offset != 0 {
        host.read_u64(metadata + size_offset * 8)?
    } else {
        return Err(format!("Multi-payload enum metadata {metadata:#x} records no payload size."));
    };
    Ok((payload_size, total - payload_size, payload_cases))
}

fn enum_case_multi_payload(host: &dyn SwiftHost, value: u64, metadata: u64) -> Result<u32, String> {
    let (payload_size, tag_bytes, payloads) = multi_payload_layout(host, metadata)?;
    let tag = load_element(host, value + payload_size, tag_bytes)?;
    if tag < payloads {
        return Ok(tag);
    }
    let payload_value = load_element(host, value, payload_size)?;
    Ok(if payload_size >= 4 {
        payloads + payload_value
    } else {
        (payload_value | ((tag - payloads) << (payload_size * 8))) + payloads
    })
}

fn store_enum_tag_multi_payload(
    host: &mut dyn SwiftHost,
    value: u64,
    metadata: u64,
    case: u32,
) -> Result<(), String> {
    let (payload_size, tag_bytes, payloads) = multi_payload_layout(host, metadata)?;
    if case < payloads {
        return store_element(host, value + payload_size, case, tag_bytes);
    }
    let empty = case - payloads;
    let (tag, payload_value) = if payload_size >= 4 {
        (payloads, empty)
    } else {
        let bits = payload_size * 8;
        (payloads + (empty >> bits), empty & ((1 << bits) - 1))
    };
    store_element(host, value + payload_size, tag, tag_bytes)?;
    store_element(host, value, payload_value, payload_size)
}

/// `SingletonMetadataInitialization::allocate` for a class template: mark it as
/// Swift type metadata and give it the value witnesses of a class reference.
fn prepare_class(
    state: &SwiftState,
    host: &mut dyn SwiftHost,
    metadata: u64,
) -> Result<(), String> {
    let data = host.read_u64(metadata + CLASS_DATA)?;
    if data & 3 == 0 {
        host.write_u64(metadata + CLASS_DATA, data | CLASS_IS_SWIFT)?;
    }
    let flags = read_u32(host, metadata + CLASS_FLAGS)?;
    let witnesses = if flags & USES_SWIFT_REFCOUNTING != 0 {
        "_$sBoWV"
    } else {
        "_$sBOWV"
    };
    let table = state
        .data_symbol(witnesses)
        .ok_or("The Swift runtime has no class value witness table.")?;
    host.write_u64(metadata.wrapping_add_signed(CLASS_VWT), table)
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
        let field_mask = u64::from(field.flags & ALIGNMENT_MASK);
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
/// fieldOffsets)`: lays out the fields from their type layouts, stores the 32-bit
/// offsets, and completes the value witness table in place.
fn init_struct_metadata(call: &mut SwiftCall<'_>) -> Result<(), String> {
    let [metadata, _, count, types, offsets] =
        [call.x[0], call.x[1], call.x[2], call.x[3], call.x[4]];
    if count > MAX_FIELDS {
        return Err(format!("Swift struct with {count} fields exceeds the budget."));
    }
    let host = &mut *call.host;
    let mut fields = Vec::new();
    for index in 0..count {
        let layout = host.read_u64(types + 8 * index)?;
        fields.push(FieldLayout {
            size: host.read_u64(layout)?,
            flags: read_u32(host, layout + LAYOUT_FLAGS)?,
            extra_inhabitants: read_u32(host, layout + LAYOUT_FLAGS + 4)?,
        });
    }
    let (field_offsets, [size, stride], flags, extra_inhabitants) = basic_layout(&fields);
    for (index, &offset) in field_offsets.iter().enumerate() {
        write_u32(host, offsets + 4 * index as u64, offset)?;
    }
    let table = host.read_u64(metadata - 8)?;
    host.write_u64(table + VWT_SIZE_OFFSET, size)?;
    host.write_u64(table + VWT_SIZE_OFFSET + 8, stride)?;
    write_u32(host, table + VWT_FLAGS_OFFSET, flags)?;
    write_u32(host, table + VWT_FLAGS_OFFSET + 4, extra_inhabitants)
}

/// `swift_updateClassMetadata2` for a non-generic class: lays out `count` fields
/// with the given type layouts, then copies the offsets to the Objective-C ivars.
pub fn update_class_metadata(
    host: &mut dyn SwiftHost,
    class: u64,
    count: u64,
    layouts: u64,
    offsets: u64,
) -> Result<(), String> {
    if count > MAX_FIELDS {
        return Err(format!("Class metadata {class:#x} has {count} fields."));
    }
    let read_only = host.read_u64(class + CLASS_DATA)? & RO_POINTER_MASK;
    let superclass = host.read_u64(class + CLASS_SUPERCLASS)?;
    let has_superclass = superclass != 0
        && host
            .class_name(superclass)
            .map_or(true, |name| name != ROOT_SWIFT_CLASS);

    // initClassFieldOffsetVector
    let (mut size, mut align_mask) = if !has_superclass {
        (HEAP_HEADER_SIZE, HEAP_HEADER_ALIGN_MASK)
    } else if host.class_is_swift(superclass)? {
        (
            u64::from(read_u32(host, superclass + CLASS_INSTANCE_SIZE)?),
            u64::from(read_u32(host, superclass + CLASS_INSTANCE_ALIGN_MASK)? & 0xffff),
        )
    } else {
        // An Objective-C superclass may be bigger at run time than the
        // compiler saw, with instance variables its @implementation declares
        // (such as FlutterStandardReader's): the Objective-C runtime then
        // slides this class's instance variables past them, as here. A class
        // Ycode models itself keeps no state in the object.
        let compiled = u64::from(read_u32(host, read_only + RO_INSTANCE_START)?);
        let parent_size = host.objc_instance_size(superclass).unwrap_or(0);
        (compiled.max((parent_size + OBJC_ALIGN_MASK) & !OBJC_ALIGN_MASK), OBJC_ALIGN_MASK)
    };
    let start = u64::from(read_u32(host, read_only + RO_INSTANCE_START)?);
    if super::trace_swift() {
        eprintln!(
            "[swift] updateClassMetadata {} start={start} size={size} superclass={}",
            String::from_utf8_lossy(&host.class_name(class).unwrap_or_default()),
            String::from_utf8_lossy(&host.class_name(superclass).unwrap_or_default()),
        );
    }
    if start < size {
        write_u32(host, read_only + RO_INSTANCE_START, size as u32)?;
    } else {
        size = start;
    }
    let mut field_layouts = Vec::with_capacity(count as usize);
    for index in 0..count {
        let layout = host.read_u64(layouts + index * 8)?;
        let field_size = host.read_u64(layout)?;
        let field_align = u64::from(read_u32(host, layout + LAYOUT_FLAGS)? & ALIGNMENT_MASK);
        field_layouts.push((field_size, field_align));
        let slot = offsets + index * 8;
        if host.read_u64(slot)? == 0 && field_size == 0 {
            continue;
        }
        let offset = (size + field_align) & !field_align;
        host.write_u64(slot, offset)?;
        size = offset + field_size;
        align_mask = align_mask.max(field_align);
    }
    write_u32(host, class + CLASS_INSTANCE_SIZE, size as u32)?;
    host.write(
        class + CLASS_INSTANCE_ALIGN_MASK,
        &(align_mask as u16).to_le_bytes(),
    )?;
    if u64::from(read_u32(host, read_only + RO_INSTANCE_SIZE)?) != size {
        write_u32(host, read_only + RO_INSTANCE_SIZE, size as u32)?;
    }

    // initObjCClass
    let ivars = host.read_u64(read_only + RO_IVARS)?;
    if ivars == 0 {
        return if count == 0 {
            Ok(())
        } else {
            Err(format!("Class {class:#x} has fields but no ivar list."))
        };
    }
    if u64::from(read_u32(host, ivars + 4)?) != count
        || u64::from(read_u32(host, ivars)?) != IVAR_ENTRY_SIZE
    {
        return Err(format!(
            "Class {class:#x} ivar list doesn't match its {count} fields."
        ));
    }
    for (index, (field_size, field_align)) in field_layouts.into_iter().enumerate() {
        let ivar = ivars + 8 + index as u64 * IVAR_ENTRY_SIZE;
        let global = host.read_u64(ivar + IVAR_OFFSET)?;
        if global != 0 {
            let offset = host.read_u64(offsets + index as u64 * 8)?;
            host.write_u64(global, offset)?;
        }
        if u64::from(read_u32(host, ivar + IVAR_SIZE)?) != field_size {
            write_u32(host, ivar + IVAR_SIZE, field_size as u32)?;
            host.write_u64(ivar + 16, 0)?;
            write_u32(
                host,
                ivar + IVAR_LOG2_ALIGNMENT,
                (field_align + 1).trailing_zeros(),
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::abi;
    use super::super::test_support::*;
    use super::*;

    const REGION: u64 = 0x5000_0000;
    const SUPERCLASS: u64 = REGION;
    const SUPER_RO: u64 = REGION + 0x100;
    const METADATA: u64 = REGION + 0x200;
    const RO: u64 = REGION + 0x300;
    const IVARS: u64 = REGION + 0x400;
    const GLOBALS: u64 = REGION + 0x500;
    const LAYOUTS: u64 = REGION + 0x600;
    const LAYOUT_POINTERS: u64 = REGION + 0x700;
    const DESCRIPTOR: u64 = REGION + 0x800;
    const CACHE: u64 = REGION + 0x900;
    const COMPLETION: u64 = REGION + 0xa00;
    const FIELD_OFFSETS: u64 = METADATA + 0x50;

    fn put_u32(host: &mut TestHost, address: u64, value: u32) {
        host.write(address, &value.to_le_bytes()).unwrap();
    }

    fn put_relative(host: &mut TestHost, address: u64, target: u64) {
        put_u32(host, address, target.wrapping_sub(address) as u32);
    }

    /// A Swift class with an Objective-C superclass and three fields: a closure,
    /// a Bool, and a reference, as the compiler leaves it for the runtime.
    fn map_class(host: &mut TestHost) {
        host.map(REGION, &[0; 0x1000]);
        host.write_u64(SUPERCLASS + CLASS_DATA, SUPER_RO).unwrap();
        host.write_u64(SUPER_RO + 24, SUPER_RO + 0x80).unwrap();
        host.write(SUPER_RO + 0x80, b"NSObject\0").unwrap();
        host.write_u64(METADATA + CLASS_SUPERCLASS, SUPERCLASS)
            .unwrap();
        host.write_u64(METADATA + CLASS_DATA, RO | CLASS_IS_SWIFT)
            .unwrap();
        put_u32(host, RO + RO_INSTANCE_START, 8);
        put_u32(host, RO + RO_INSTANCE_SIZE, 8);
        host.write_u64(RO + RO_IVARS, IVARS).unwrap();
        put_u32(host, IVARS, IVAR_ENTRY_SIZE as u32);
        put_u32(host, IVARS + 4, 3);
        let fields = [(16, 7), (1, 0), (8, 7)];
        for (index, (size, align)) in fields.into_iter().enumerate() {
            let index = index as u64;
            let ivar = IVARS + 8 + index * IVAR_ENTRY_SIZE;
            host.write_u64(ivar + IVAR_OFFSET, GLOBALS + index * 8)
                .unwrap();
            // The compiler doesn't know the closure's size.
            put_u32(host, ivar + IVAR_SIZE, if index == 0 { 0 } else { size });
            let layout = LAYOUTS + index * 24;
            host.write_u64(layout, u64::from(size)).unwrap();
            put_u32(host, layout + LAYOUT_FLAGS, align);
            host.write_u64(LAYOUT_POINTERS + index * 8, layout).unwrap();
        }
    }

    #[test]
    fn updating_class_metadata_lays_out_fields_after_an_objc_superclass() {
        let (_, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        map_class(&mut host);
        update_class_metadata(&mut host, METADATA, 3, LAYOUT_POINTERS, FIELD_OFFSETS).unwrap();
        let offsets: Vec<u64> = (0..3)
            .map(|i| host.read_u64(FIELD_OFFSETS + i * 8).unwrap())
            .collect();
        assert_eq!(offsets, [8, 24, 32]);
        let globals: Vec<u64> = (0..3)
            .map(|i| host.read_u64(GLOBALS + i * 8).unwrap())
            .collect();
        assert_eq!(globals, offsets);
        assert_eq!(read_u32(&host, METADATA + CLASS_INSTANCE_SIZE).unwrap(), 40);
        assert_eq!(
            read_u32(&host, METADATA + CLASS_INSTANCE_ALIGN_MASK).unwrap() & 0xffff,
            15
        );
        assert_eq!(read_u32(&host, RO + RO_INSTANCE_SIZE).unwrap(), 40);
        assert_eq!(read_u32(&host, RO + RO_INSTANCE_START).unwrap(), 8);
        // The closure ivar gets its runtime size and alignment.
        assert_eq!(read_u32(&host, IVARS + 8 + IVAR_SIZE).unwrap(), 16);
        assert_eq!(read_u32(&host, IVARS + 8 + IVAR_LOG2_ALIGNMENT).unwrap(), 3);
    }

    #[test]
    fn updating_class_metadata_checks_the_ivar_list() {
        let (_, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        map_class(&mut host);
        let error = update_class_metadata(&mut host, METADATA, 2, LAYOUT_POINTERS, FIELD_OFFSETS)
            .unwrap_err();
        assert!(error.contains("ivar list"), "{error}");
    }

    fn map_descriptor(host: &mut TestHost, flags: u32) {
        map_class(host);
        put_u32(host, DESCRIPTOR, flags);
        let init = DESCRIPTOR + CLASS_DESCRIPTOR_SIZE;
        put_relative(host, init, CACHE);
        put_relative(host, init + 4, METADATA);
        put_relative(host, init + 8, COMPLETION);
    }

    #[test]
    fn singleton_metadata_runs_the_completion_function_once() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        map_descriptor(
            &mut host,
            KIND_CLASS | (SINGLETON_INITIALIZATION << INITIALIZATION_SHIFT),
        );
        let mut completions = 0;
        for _ in 0..2 {
            let mut x = [0; 32];
            x[1] = DESCRIPTOR;
            run_guest(
                &mut state,
                &mut host,
                "_swift_getSingletonMetadata",
                &mut x,
                &mut |pc, x, host| {
                    assert_eq!(pc, COMPLETION);
                    assert_eq!((x[0], x[2]), (METADATA, 0));
                    assert_ne!(x[1], 0, "completion context");
                    completions += 1;
                    update_class_metadata(host, x[0], 3, LAYOUT_POINTERS, FIELD_OFFSETS).unwrap();
                    x[0] = 0;
                    x[1] = 0;
                },
            )
            .unwrap();
            assert_eq!((x[0], x[1]), (METADATA, STATE_COMPLETE));
        }
        assert_eq!(completions, 1);
        assert_eq!(host.read_u64(CACHE).unwrap(), METADATA);
        assert_eq!(host.read_u64(GLOBALS + 8).unwrap(), 24);
        // A class that uses Objective-C reference counting gets the unknown-object
        // value witnesses.
        assert_eq!(
            host.read_u64(METADATA - 8).unwrap(),
            state.data_symbol("_$sBOWV").unwrap()
        );
    }

    #[test]
    fn singleton_metadata_rejects_what_it_cannot_initialize() {
        let singleton = SINGLETON_INITIALIZATION << INITIALIZATION_SHIFT;
        for (flags, message) in [
            (KIND_CLASS | FLAG_GENERIC | singleton, "generic"),
            (KIND_CLASS, "no singleton"),
            (
                KIND_CLASS | HAS_RESILIENT_SUPERCLASS | singleton,
                "resilient superclass",
            ),
        ] {
            let (result, ..) = run(
                "_swift_getSingletonMetadata",
                &[0, DESCRIPTOR],
                |_, host| {
                    map_descriptor(host, flags);
                },
            );
            let error = result.unwrap_err();
            assert!(error.contains(message), "{error}");
        }
    }

    #[test]
    fn struct_singleton_metadata_runs_the_completion_function_once() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        host.map(REGION, &[0; 0x1000]);
        // A unique, non-generic struct with singleton metadata initialization.
        put_u32(
            &mut host,
            DESCRIPTOR,
            KIND_STRUCT | 0x40 | (SINGLETON_INITIALIZATION << INITIALIZATION_SHIFT),
        );
        let init = DESCRIPTOR + VALUE_DESCRIPTOR_SIZE;
        put_relative(&mut host, init, CACHE);
        put_relative(&mut host, init + 4, METADATA);
        put_relative(&mut host, init + 8, COMPLETION);
        let mut completions = 0;
        for _ in 0..2 {
            let mut x = [0; 32];
            x[1] = DESCRIPTOR;
            run_guest(
                &mut state,
                &mut host,
                "_swift_getSingletonMetadata",
                &mut x,
                &mut |pc, x, _| {
                    assert_eq!([pc, x[0]], [COMPLETION, METADATA]);
                    completions += 1;
                    x[0] = 0;
                },
            )
            .unwrap();
            assert_eq!([x[0], x[1]], [METADATA, STATE_COMPLETE]);
        }
        assert_eq!(completions, 1);
        assert_eq!(host.read_u64(CACHE).unwrap(), METADATA);
        // Struct metadata keeps the value witnesses the compiler emitted.
        assert_eq!(host.read_u64(METADATA - 8).unwrap(), 0);
    }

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
    fn init_struct_metadata_fills_offsets_and_value_witnesses() {
        let base = TEST_HEAP_BASE + 0x8000;
        let (table, metadata, types, offsets) = (base, base + 0x80, base + 0x100, base + 0x180);
        let layouts = [base + 0x200, base + 0x220];
        let (result, _, _, host) = run(
            "_swift_initStructMetadata",
            &[metadata, 0x100, 2, types, offsets],
            |_, host| {
                host.write_u64(metadata - 8, table).unwrap();
                for (index, (&layout, (size, flags))) in
                    layouts.iter().zip([(1_u64, 0_u32), (8, 7)]).enumerate()
                {
                    host.write_u64(types + 8 * index as u64, layout).unwrap();
                    host.write_u64(layout, size).unwrap();
                    host.write(layout + LAYOUT_FLAGS, &flags.to_le_bytes()).unwrap();
                }
            },
        );
        result.unwrap();
        assert_eq!(host.read(offsets, 8).unwrap(), [0, 0, 0, 0, 8, 0, 0, 0]);
        assert_eq!(host.read_u64(table + VWT_SIZE_OFFSET).unwrap(), 16);
        assert_eq!(host.read_u64(table + VWT_SIZE_OFFSET + 8).unwrap(), 16);
        assert_eq!(read_u32(&host, table + VWT_FLAGS_OFFSET).unwrap(), 7);
    }

    fn witness(state: &mut SwiftState, host: &mut TestHost, name: &str, args: &[u64]) -> u64 {
        let mut x = [0; 32];
        x[..args.len()].copy_from_slice(args);
        run_guest(state, host, name, &mut x, &mut |pc, _, _| {
            panic!("unexpected guest call to {pc:#x}")
        })
        .unwrap();
        x[0]
    }

    #[test]
    fn closure_value_witnesses_copy_and_retain_the_context() {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        let table = state.data_symbol("_$syycWV").unwrap();
        assert_eq!(host.read_u64(table + VWT_SIZE_OFFSET).unwrap(), 16);
        let context = abi::alloc_object(&mut host, 0x1000, 32).unwrap();
        let src = host.alloc(16).unwrap();
        let dst = host.alloc(24).unwrap();
        host.write_u64(src, 0x1_2345_0000).unwrap();
        host.write_u64(src + 8, context).unwrap();
        let copy = "_$syycWV.initializeWithCopy";
        assert_eq!(witness(&mut state, &mut host, copy, &[dst, src]), dst);
        assert_eq!(host.read_u64(dst).unwrap(), 0x1_2345_0000);
        assert_eq!(host.read_u64(dst + 8).unwrap(), context);
        assert_eq!(
            host.read_u64(context + 8).unwrap(),
            abi::INITIAL_REFCOUNT + (1 << 33)
        );
        witness(&mut state, &mut host, "_$syycWV.destroy", &[dst]);
        assert_eq!(host.read_u64(context + 8).unwrap(), abi::INITIAL_REFCOUNT);
        // Optional closures use the function pointer's extra inhabitants.
        let get = "_$syycWV.getEnumTagSinglePayload";
        let store = "_$syycWV.storeEnumTagSinglePayload";
        assert_eq!(witness(&mut state, &mut host, get, &[dst, 1]), 0);
        witness(&mut state, &mut host, store, &[dst, 1, 1]);
        assert_eq!(host.read_u64(dst).unwrap(), 0);
        assert_eq!(witness(&mut state, &mut host, get, &[dst, 1]), 1);
    }
}
