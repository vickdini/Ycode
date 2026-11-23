//! Object allocation, reference counting, boxes, swift_once, and the value witness tables for builtin reference types.
//!
//! Reference counts use the arm64 Swift 5 inline `RefCountBits` layout:
//!
//! | bits  | field                                        |
//! |-------|----------------------------------------------|
//! | 0     | PureSwiftDealloc                             |
//! | 1–31  | UnownedRefCount                              |
//! | 32    | IsDeiniting                                  |
//! | 33–62 | StrongExtraRefCount (strong count minus one) |
//! | 63    | UseSlowRC (side table or immortal)           |
//!
//! An object whose low 32 bits are all set is immortal and never changes.
//!
//! When the last strong reference goes away the host marks the object deiniting but
//! does not run its heap destroyer: the object is leaked. Guest destructors may
//! release other objects or touch Objective-C state the simulator tracks separately,
//! and leaking keeps every outstanding pointer valid.

use std::collections::{BTreeMap, BTreeSet};

use super::{Outcome, SwiftCall, SwiftData, SwiftHost, SwiftState, abi};

/// `swift_isaMask`. libobjc on the arm64 simulator uses the ptrauth-style
/// `ISA_MASK` (objc4 isa.h, `__has_feature(ptrauth_calls) || TARGET_OS_SIMULATOR`).
/// The simulator stores plain class pointers as isa, which all lie below bit 55 and
/// are 8-byte aligned, so masking leaves them unchanged.
pub const ISA_MASK: u64 = 0x007f_ffff_ffff_fff8;

/// iOS version reported to `_swift_stdlib_operatingSystemVersion`, matching the
/// iphonesimulator 18.5 SDK the fixtures are built with.
const OS_VERSION: [u64; 3] = [18, 5, 0];

const PURE_SWIFT_DEALLOC: u64 = 1;
const UNOWNED_SHIFT: u64 = 1;
const UNOWNED_MASK: u64 = 0x7fff_ffff << UNOWNED_SHIFT;
const IS_DEINITING: u64 = 1 << 32;
const STRONG_SHIFT: u64 = 33;
const STRONG_ONE: u64 = 1 << STRONG_SHIFT;
const STRONG_MAX: u64 = 0x3fff_ffff;
const USE_SLOW_RC: u64 = 1 << 63;
const IMMORTAL_MASK: u64 = 0xffff_ffff;

/// `MetadataKind::HeapLocalVariable` and `HeapGenericLocalVariable`.
const KIND_HEAP_LOCAL: u64 = 0x400;
const KIND_HEAP_GENERIC_LOCAL: u64 = 0x500;
/// Values above this in a metadata's first word are an isa: the metadata is a class.
const LAST_ENUMERATED_KIND: u64 = 0x7ff;
/// `ClassFlags::UsesSwiftRefcounting`.
const CLASS_USES_SWIFT_REFCOUNTING: u32 = 2;
/// `SWIFT_CLASS_IS_SWIFT_MASK` covering the legacy and stable ABI bits.
const CLASS_IS_SWIFT: u64 = 3;

/// arm64 BridgeObject bits (swift/ABI/System.h).
const BRIDGE_SPARE_BITS: u64 = 0xf000_0000_0000_0007;
const BRIDGE_OBJC_BIT: u64 = 0x4000_0000_0000_0000;

/// Pointer extra inhabitants: every value below `LeastValidPointerValue` (4 GiB on
/// arm64 Darwin) is one, capped at `INT_MAX`.
const LEAST_VALID_POINTER: u64 = 0x1_0000_0000;
const POINTER_EXTRA_INHABITANTS: u32 = 0x7fff_ffff;

/// Value witness table layout.
const VWT_SIZE_OFFSET: u64 = 64;
const VWT_FLAGS_OFFSET: u64 = 80;
const VWT_BYTES: usize = 88;
const VWT_ALIGNMENT_MASK: u32 = 0xff;
/// Alignment mask 7, non-POD, inline, bitwise takable.
const REFERENCE_VWT_FLAGS: u32 = 0x0001_0007;

const NATIVE_WITNESSES: [&str; 8] = [
    "_$sBoWV.initializeBufferWithCopyOfBuffer",
    "_$sBoWV.destroy",
    "_$sBoWV.initializeWithCopy",
    "_$sBoWV.assignWithCopy",
    "_$sBoWV.initializeWithTake",
    "_$sBoWV.assignWithTake",
    "_$sBoWV.getEnumTagSinglePayload",
    "_$sBoWV.storeEnumTagSinglePayload",
];
const UNKNOWN_WITNESSES: [&str; 8] = [
    "_$sBOWV.initializeBufferWithCopyOfBuffer",
    "_$sBOWV.destroy",
    "_$sBOWV.initializeWithCopy",
    "_$sBOWV.assignWithCopy",
    "_$sBOWV.initializeWithTake",
    "_$sBOWV.assignWithTake",
    "_$sBOWV.getEnumTagSinglePayload",
    "_$sBOWV.storeEnumTagSinglePayload",
];
const BOX_DESTROY: &str = "_swift_allocBox.destroy";
const UNKNOWN_RETAIN: &str = "_swift_unknownObjectRetain";
const UNKNOWN_RELEASE: &str = "_swift_unknownObjectRelease";

#[derive(Default)]
pub struct State {
    /// Objects this group allocated, mapped to the heap block that holds them.
    allocations: BTreeMap<u64, u64>,
    /// Generic box metadata by boxed type.
    boxes: BTreeMap<u64, u64>,
    /// `swift_once` predicates whose initializer is running.
    once_running: BTreeSet<u64>,
    native_vwt: u64,
    box_destroy: u64,
    /// Stubs that reach the simulator's Objective-C reference counting.
    unknown_retain: u64,
    unknown_release: u64,
}

pub fn install(state: &mut SwiftState, data: &mut SwiftData) {
    let isa_mask = data.symbol("_swift_isaMask", 8);
    data.set_u64(isa_mask, ISA_MASK);
    state.runtime.native_vwt = reference_vwt(data, "_$sBoWV", &NATIVE_WITNESSES);
    reference_vwt(data, "_$sBOWV", &UNKNOWN_WITNESSES);
    state.runtime.box_destroy = data.stub(BOX_DESTROY);
    state.runtime.unknown_retain = data.stub(UNKNOWN_RETAIN);
    state.runtime.unknown_release = data.stub(UNKNOWN_RELEASE);
}

fn reference_vwt(data: &mut SwiftData, name: &'static str, witnesses: &[&'static str; 8]) -> u64 {
    let table = data.symbol(name, VWT_BYTES);
    for (index, witness) in witnesses.iter().enumerate() {
        let stub = data.stub(witness);
        data.set_u64(table + index as u64 * 8, stub);
    }
    data.set_u64(table + VWT_SIZE_OFFSET, 8);
    data.set_u64(table + VWT_SIZE_OFFSET + 8, 8);
    data.set_u32(table + VWT_FLAGS_OFFSET, REFERENCE_VWT_FLAGS);
    data.set_u32(table + VWT_FLAGS_OFFSET + 4, POINTER_EXTRA_INHABITANTS);
    table
}

pub fn call(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Option<Result<Outcome, String>> {
    let name = call.name;
    if let Some(index) = NATIVE_WITNESSES.iter().position(|w| *w == name) {
        return Some(witness(state, call, index, false));
    }
    if let Some(index) = UNKNOWN_WITNESSES.iter().position(|w| *w == name) {
        return Some(witness(state, call, index, true));
    }
    Some(match name {
        "_swift_allocObject" => alloc_object(state, call),
        "_swift_retain" => retain(call.host, call.x[0]).map(|()| Outcome::Return),
        "_swift_release" => release(call.host, call.x[0]).map(|()| Outcome::Return),
        "_swift_deallocObject" | "_swift_deallocClassInstance" => {
            dealloc_object(state, call.host, call.x[0]).map(|()| Outcome::Return)
        }
        "_swift_allocBox" => alloc_box(state, call),
        BOX_DESTROY => destroy_box(call),
        // On Darwin a Swift error is an Objective-C object (NSError or a native
        // Swift error box), so these behave like swift_unknownObjectRetain.
        "_swift_errorRetain" => {
            let object = call.x[0];
            refcount_ops(state, call, true, Some(object), &[(RETAIN, object)])
        }
        "_swift_errorRelease" => {
            let object = call.x[0];
            refcount_ops(state, call, true, None, &[(RELEASE, object)])
        }
        // Native Swift objects passed as AnyObject. Objective-C objects fall through
        // to the simulator's Objective-C reference counting.
        UNKNOWN_RETAIN | UNKNOWN_RELEASE => {
            let object = call.x[0];
            if !is_native_object(call.host, object) {
                return None;
            }
            if name == UNKNOWN_RETAIN {
                retain(call.host, object)
            } else {
                release(call.host, object)
            }
            .map(|()| Outcome::Return)
        }
        "_swift_bridgeObjectRetain" | "_swift_bridgeObjectRelease" => {
            let value = call.x[0];
            if value as i64 >= 0 && value & BRIDGE_OBJC_BIT != 0 {
                return None;
            }
            // Negative values are tagged pointers or immortal strings: no-ops.
            let object = if value as i64 > 0 {
                value & !BRIDGE_SPARE_BITS
            } else {
                0
            };
            if name == "_swift_bridgeObjectRetain" {
                retain(call.host, object)
            } else {
                release(call.host, object)
            }
            .map(|()| Outcome::Return)
        }
        "_swift_once" => once(state, call),
        "__swift_stdlib_operatingSystemVersion" => operating_system_version(call),
        _ => return None,
    })
}

fn read_u32(host: &dyn SwiftHost, address: u64) -> Result<u32, String> {
    host.read(address, 4)
        .and_then(|bytes| bytes.first_chunk::<4>().copied())
        .map(u32::from_le_bytes)
        .ok_or_else(|| format!("Swift read outside mapped memory at {address:#x}."))
}

/// `swift_retain`: adds one strong reference to a native object.
pub fn retain(host: &mut dyn SwiftHost, object: u64) -> Result<(), String> {
    // The runtime ignores null and negative (tagged) pointers.
    if object as i64 <= 0 {
        return Ok(());
    }
    let bits = host.read_u64(object + 8)?;
    if bits & IMMORTAL_MASK == IMMORTAL_MASK {
        return Ok(());
    }
    if bits & USE_SLOW_RC != 0 {
        return Err(format!(
            "Swift object {object:#x} uses a reference count side table, which the simulator does not support."
        ));
    }
    if (bits >> STRONG_SHIFT) & STRONG_MAX == STRONG_MAX {
        return Err(format!(
            "Swift object {object:#x} was retained too many times."
        ));
    }
    host.write_u64(object + 8, bits + STRONG_ONE)
}

/// `swift_release`: drops one strong reference. The last release marks the object
/// deiniting and leaks it instead of running its destroyer.
pub fn release(host: &mut dyn SwiftHost, object: u64) -> Result<(), String> {
    if object as i64 <= 0 {
        return Ok(());
    }
    let bits = host.read_u64(object + 8)?;
    if bits & IMMORTAL_MASK == IMMORTAL_MASK {
        return Ok(());
    }
    if bits & USE_SLOW_RC != 0 {
        return Err(format!(
            "Swift object {object:#x} uses a reference count side table, which the simulator does not support."
        ));
    }
    let bits = if (bits >> STRONG_SHIFT) & STRONG_MAX != 0 {
        bits - STRONG_ONE
    } else if bits & IS_DEINITING != 0 {
        return Err(format!("Swift object {object:#x} was over-released."));
    } else {
        bits | IS_DEINITING
    };
    host.write_u64(object + 8, bits)
}

/// Whether `object` is a heap object that uses Swift native reference counting,
/// following `objectUsesNativeSwiftReferenceCounting`.
pub fn is_native_object(host: &dyn SwiftHost, object: u64) -> bool {
    if object as i64 <= 0 {
        return false;
    }
    let Ok(metadata) = host.read_u64(object).map(|isa| isa & ISA_MASK) else {
        return false;
    };
    match host.read_u64(metadata) {
        Ok(KIND_HEAP_LOCAL | KIND_HEAP_GENERIC_LOCAL) => true,
        Ok(kind) if kind > LAST_ENUMERATED_KIND => {
            host.read_u64(metadata + 32)
                .is_ok_and(|bits| bits & CLASS_IS_SWIFT != 0)
                && read_u32(host, metadata + 40)
                    .is_ok_and(|flags| flags & CLASS_USES_SWIFT_REFCOUNTING != 0)
        }
        _ => false,
    }
}

fn alloc_object(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [metadata, size, align_mask] = [call.x[0], call.x[1], call.x[2]];
    call.x[0] = allocate(state, call.host, metadata, size, align_mask)?;
    Ok(Outcome::Return)
}

fn allocate(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    metadata: u64,
    size: u64,
    align_mask: u64,
) -> Result<u64, String> {
    if size > 1 << 30 || align_mask > 0xffff || !(align_mask + 1).is_power_of_two() {
        return Err(format!(
            "Unsupported Swift object allocation of {size} bytes with alignment mask {align_mask:#x}."
        ));
    }
    let (base, object) = if align_mask <= 15 {
        let object = abi::alloc_object(host, metadata, size)?;
        (object, object)
    } else {
        let base = host.alloc((size.max(abi::HEAP_OBJECT_HEADER) + align_mask) as usize)?;
        let object = (base + align_mask) & !align_mask;
        host.write_u64(object, metadata)?;
        host.write_u64(object + 8, abi::INITIAL_REFCOUNT)?;
        (base, object)
    };
    state.runtime.allocations.insert(object, base);
    Ok(object)
}

/// Frees an object this group allocated once no unowned references remain.
/// Objects from elsewhere (static objects, Objective-C allocations) are left alone.
fn dealloc_object(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    object: u64,
) -> Result<(), String> {
    let Some(&base) = state.runtime.allocations.get(&object) else {
        return Ok(());
    };
    let bits = host.read_u64(object + 8)?;
    if bits & USE_SLOW_RC != 0 || (bits & UNOWNED_MASK) >> UNOWNED_SHIFT > 1 {
        // Outstanding unowned references keep the memory alive; leak it.
        return Ok(());
    }
    state.runtime.allocations.remove(&object);
    host.free(base)
}

/// `swift_allocBox(type)`: returns the box in x0 and the address of its value in x1.
fn alloc_box(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let boxed = call.x[0];
    let vwt = call.host.read_u64(boxed.wrapping_sub(8))?;
    let size = call.host.read_u64(vwt + VWT_SIZE_OFFSET)?;
    let align_mask = u64::from(read_u32(call.host, vwt + VWT_FLAGS_OFFSET)? & VWT_ALIGNMENT_MASK);
    let offset = (abi::HEAP_OBJECT_HEADER + align_mask) & !align_mask;
    let metadata = match state.runtime.boxes.get(&boxed) {
        Some(&metadata) => metadata,
        None => {
            // GenericBoxHeapMetadata: destroy and value witnesses before the address
            // point, then kind, header offset, and the boxed type.
            let full = call.host.alloc(40)?;
            call.host.write_u64(full, state.runtime.box_destroy)?;
            call.host.write_u64(full + 8, state.runtime.native_vwt)?;
            call.host.write_u64(full + 16, KIND_HEAP_GENERIC_LOCAL)?;
            call.host.write(full + 24, &(offset as u32).to_le_bytes())?;
            call.host.write_u64(full + 32, boxed)?;
            state.runtime.boxes.insert(boxed, full + 16);
            full + 16
        }
    };
    let object = allocate(
        state,
        call.host,
        metadata,
        offset.checked_add(size).ok_or("Swift box size overflow.")?,
        align_mask.max(7),
    )?;
    call.x[0] = object;
    call.x[1] = object + offset;
    Ok(Outcome::Return)
}

/// Heap destroyer of generic boxes: destroys the value, then frees the box.
fn destroy_box(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let object = call.x[20];
    let metadata = call.host.read_u64(object)?;
    let offset = u64::from(read_u32(call.host, metadata + 8)?);
    let boxed = call.host.read_u64(metadata + 16)?;
    let vwt = call.host.read_u64(boxed.wrapping_sub(8))?;
    let destroy = call.host.read_u64(vwt + 8)?;
    Ok(Outcome::Call {
        target: destroy,
        args: vec![object + offset, boxed],
        context: None,
        resume: |state, call, data| {
            dealloc_object(state, call.host, data[0])?;
            Ok(Outcome::Return)
        },
        data: vec![object],
    })
}

const RETAIN: u64 = 0;
const RELEASE: u64 = 1;

/// Applies reference count operations in order, then returns `result` in x0.
/// With `unknown` set, objects that are not native Swift objects go through the
/// simulator's Objective-C reference counting via a guest call to its stub.
fn refcount_ops(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    unknown: bool,
    result: Option<u64>,
    ops: &[(u64, u64)],
) -> Result<Outcome, String> {
    for (index, &(op, object)) in ops.iter().enumerate() {
        if unknown && object as i64 > 0 && !is_native_object(call.host, object) {
            let mut data = vec![u64::from(result.is_some()), result.unwrap_or(0)];
            data.extend(
                ops[index + 1..]
                    .iter()
                    .flat_map(|&(op, object)| [op, object]),
            );
            return Ok(Outcome::Call {
                target: if op == RETAIN {
                    state.runtime.unknown_retain
                } else {
                    state.runtime.unknown_release
                },
                args: vec![object],
                context: None,
                resume: |state, call, data| {
                    let result = (data[0] != 0).then_some(data[1]);
                    let ops: Vec<(u64, u64)> = data[2..]
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|&[op, object]| (op, object))
                        .collect();
                    refcount_ops(state, call, true, result, &ops)
                },
                data,
            });
        }
        if op == RETAIN {
            retain(call.host, object)?;
        } else {
            release(call.host, object)?;
        }
    }
    if let Some(result) = result {
        call.x[0] = result;
    }
    Ok(Outcome::Return)
}

/// Value witnesses of `Builtin.NativeObject` (`unknown` false) and
/// `Builtin.UnknownObject` (`unknown` true).
fn witness(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    index: usize,
    unknown: bool,
) -> Result<Outcome, String> {
    let [a, b, c] = [call.x[0], call.x[1], call.x[2]];
    match index {
        // initializeBufferWithCopyOfBuffer, initializeWithCopy
        0 | 2 => {
            let value = call.host.read_u64(b)?;
            call.host.write_u64(a, value)?;
            refcount_ops(state, call, unknown, Some(a), &[(RETAIN, value)])
        }
        // destroy
        1 => {
            let value = call.host.read_u64(a)?;
            refcount_ops(state, call, unknown, None, &[(RELEASE, value)])
        }
        // assignWithCopy
        3 => {
            let old = call.host.read_u64(a)?;
            let new = call.host.read_u64(b)?;
            call.host.write_u64(a, new)?;
            refcount_ops(
                state,
                call,
                unknown,
                Some(a),
                &[(RETAIN, new), (RELEASE, old)],
            )
        }
        // initializeWithTake
        4 => {
            let value = call.host.read_u64(b)?;
            call.host.write_u64(a, value)?;
            call.x[0] = a;
            Ok(Outcome::Return)
        }
        // assignWithTake
        5 => {
            let old = call.host.read_u64(a)?;
            let new = call.host.read_u64(b)?;
            call.host.write_u64(a, new)?;
            refcount_ops(state, call, unknown, Some(a), &[(RELEASE, old)])
        }
        // getEnumTagSinglePayload(value, emptyCases)
        6 => {
            call.x[0] = u64::from(enum_tag(call.host, a, b as u32)?);
            Ok(Outcome::Return)
        }
        // storeEnumTagSinglePayload(value, whichCase, emptyCases)
        7 => {
            store_enum_tag(call.host, a, b as u32, c as u32)?;
            Ok(Outcome::Return)
        }
        _ => unreachable!("reference value witness index {index}"),
    }
}

/// `getEnumTagSinglePayloadImpl` for an 8-byte pointer payload.
fn enum_tag(host: &dyn SwiftHost, value: u64, empty_cases: u32) -> Result<u32, String> {
    if empty_cases > POINTER_EXTRA_INHABITANTS {
        // One extra tag byte follows the payload.
        let tag = host
            .read(value + 8, 1)
            .ok_or_else(|| format!("Swift enum tag outside mapped memory at {:#x}.", value + 8))?
            [0];
        if tag != 0 {
            let index = read_u32(host, value)?;
            return Ok(index
                .wrapping_add(POINTER_EXTRA_INHABITANTS)
                .wrapping_add(1));
        }
    }
    let pointer = host.read_u64(value)?;
    Ok(if pointer < LEAST_VALID_POINTER {
        // swift_getHeapObjectExtraInhabitantIndex(pointer) + 1
        (pointer as u32).wrapping_add(1)
    } else {
        0
    })
}

/// `storeEnumTagSinglePayloadImpl` for an 8-byte pointer payload.
fn store_enum_tag(
    host: &mut dyn SwiftHost,
    value: u64,
    which_case: u32,
    empty_cases: u32,
) -> Result<(), String> {
    let tag_bytes = empty_cases > POINTER_EXTRA_INHABITANTS;
    if which_case <= POINTER_EXTRA_INHABITANTS {
        if tag_bytes {
            host.write(value + 8, &[0])?;
        }
        if which_case != 0 {
            host.write_u64(value, u64::from(which_case - 1))?;
        }
        return Ok(());
    }
    let case_index = which_case - 1 - POINTER_EXTRA_INHABITANTS;
    host.write_u64(value, u64::from(case_index))?;
    if tag_bytes {
        host.write(value + 8, &[1])?;
    }
    Ok(())
}

/// `swift_once(predicate, fn, context)` with `dispatch_once_f` semantics: the
/// predicate becomes ~0 once `fn(context)` has returned.
fn once(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [predicate, function, context] = [call.x[0], call.x[1], call.x[2]];
    if call.host.read_u64(predicate)? == u64::MAX {
        return Ok(Outcome::Return);
    }
    if !state.runtime.once_running.insert(predicate) {
        return Err(format!(
            "swift_once for predicate {predicate:#x} re-entered while its initializer runs."
        ));
    }
    Ok(Outcome::Call {
        target: function,
        args: vec![context],
        context: None,
        resume: |state, call, data| {
            state.runtime.once_running.remove(&data[0]);
            call.host.write_u64(data[0], u64::MAX)?;
            Ok(Outcome::Return)
        },
        data: vec![predicate],
    })
}

/// `_swift_stdlib_operatingSystemVersion()` returns `{major, minor, patch}` as three
/// Ints, which the C calling convention returns indirectly through x8.
fn operating_system_version(call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let result = call.x[8];
    for (index, part) in OS_VERSION.iter().enumerate() {
        call.host.write_u64(result + index as u64 * 8, *part)?;
    }
    Ok(Outcome::Return)
}

#[cfg(test)]
mod tests {
    use super::super::test_support::*;
    use super::super::{SWIFT_CONTINUATION_RETURN, SwiftCall};
    use super::*;

    const OBJECT: u64 = 0x9000_0000;
    const METADATA: u64 = 0x9100_0000;

    /// Continues a host frame after the guest callback "returns".
    fn resume(
        state: &mut SwiftState,
        host: &mut TestHost,
        x: &mut [u64; 32],
    ) -> Result<u64, String> {
        let mut v = [[0; 16]; 32];
        state.resume(&mut SwiftCall {
            name: "",
            x,
            v: &mut v,
            sp: 0,
            tid: 0,
            host,
        })
    }

    /// Maps a native Swift class metadata and an instance with the given refcount.
    fn native_object(host: &mut TestHost, bits: u64) {
        let mut class = vec![0_u8; 80];
        class[0..8].copy_from_slice(&0x9200_0000_u64.to_le_bytes()); // isa
        class[32..40].copy_from_slice(&2_u64.to_le_bytes()); // stable Swift ABI bit
        class[40..44].copy_from_slice(&CLASS_USES_SWIFT_REFCOUNTING.to_le_bytes());
        host.map(METADATA, &class);
        let mut object = vec![0_u8; 32];
        object[0..8].copy_from_slice(&METADATA.to_le_bytes());
        object[8..16].copy_from_slice(&bits.to_le_bytes());
        host.map(OBJECT, &object);
    }

    fn bits(host: &TestHost) -> u64 {
        host.read_u64(OBJECT + 8).unwrap()
    }

    #[test]
    fn alloc_object_writes_header_and_initial_refcount() {
        let (result, x, state, host) = run("_swift_allocObject", &[METADATA, 40, 7], |_, _| {});
        assert_eq!(result.unwrap(), 0x1234);
        let object = x[0];
        assert_eq!(object % 16, 0);
        assert_eq!(host.read_u64(object).unwrap(), METADATA);
        // One strong reference, one unowned reference, PureSwiftDealloc.
        assert_eq!(host.read_u64(object + 8).unwrap(), 3);
        assert!(state.runtime.allocations.contains_key(&object));

        let (_, x, state, host) = run("_swift_allocObject", &[METADATA, 40, 63], |_, _| {});
        assert_eq!(x[0] % 64, 0);
        assert_eq!(host.read_u64(x[0] + 8).unwrap(), 3);
        assert_ne!(state.runtime.allocations[&x[0]], 0);
    }

    #[test]
    fn retain_and_release_follow_inline_refcount_bits() {
        let (result, x, _, host) = run("_swift_retain", &[OBJECT], |_, host| {
            native_object(host, 3);
        });
        assert_eq!(result.unwrap(), 0x1234);
        assert_eq!(x[0], OBJECT, "swift_retain returns its argument");
        assert_eq!(bits(&host), 3 | STRONG_ONE);

        let (_, _, _, host) = run("_swift_release", &[OBJECT], |_, host| {
            native_object(host, 3 | STRONG_ONE);
        });
        assert_eq!(bits(&host), 3);

        // The last release marks the object deiniting and leaks it.
        let (result, _, _, host) = run("_swift_release", &[OBJECT], |_, host| {
            native_object(host, 3);
        });
        result.unwrap();
        assert_eq!(bits(&host), 3 | IS_DEINITING);

        let (result, _, _, _) = run("_swift_release", &[OBJECT], |_, host| {
            native_object(host, 3 | IS_DEINITING);
        });
        assert!(result.unwrap_err().contains("over-released"));

        // Immortal objects never change; null and tagged pointers are ignored.
        let immortal = IMMORTAL_MASK | USE_SLOW_RC | (2 << STRONG_SHIFT);
        for name in ["_swift_retain", "_swift_release"] {
            let (_, _, _, host) = run(name, &[OBJECT], |_, host| native_object(host, immortal));
            assert_eq!(bits(&host), immortal);
            run(name, &[0], |_, _| {}).0.unwrap();
            run(name, &[0x8000_0000_0000_0010], |_, _| {}).0.unwrap();
        }

        let (result, _, _, _) = run("_swift_retain", &[OBJECT], |_, host| {
            native_object(host, USE_SLOW_RC | 0x1234);
        });
        assert!(result.unwrap_err().contains("side table"));
    }

    #[test]
    fn dealloc_frees_only_own_objects_without_unowned_references() {
        for name in ["_swift_deallocObject", "_swift_deallocClassInstance"] {
            // The first test allocation lands at the heap base.
            let (result, _, state, _) = run(name, &[TEST_HEAP_BASE, 32, 7], |state, host| {
                let object = allocate(state, host, METADATA, 32, 7).unwrap();
                assert_eq!(object, TEST_HEAP_BASE);
                host.write_u64(object + 8, 3 | IS_DEINITING).unwrap();
            });
            result.unwrap();
            assert!(state.runtime.allocations.is_empty());
        }
        let (result, x, mut state, mut host) =
            run("_swift_allocObject", &[METADATA, 32, 7], |_, _| {});
        result.unwrap();
        let object = x[0];
        // A second unowned reference keeps the object alive.
        host.write_u64(object + 8, 5 | IS_DEINITING).unwrap();
        dealloc_object(&mut state, &mut host, object).unwrap();
        assert!(state.runtime.allocations.contains_key(&object));
        host.write_u64(object + 8, 3 | IS_DEINITING).unwrap();
        dealloc_object(&mut state, &mut host, object).unwrap();
        assert!(!state.runtime.allocations.contains_key(&object));
        // Unknown objects are left alone.
        dealloc_object(&mut state, &mut host, OBJECT).unwrap();
    }

    #[test]
    fn alloc_box_uses_value_witness_size_and_alignment() {
        const TYPE: u64 = 0x9300_0010;
        const VWT: u64 = 0x9400_0000;
        let setup = |align_mask: u32| {
            move |_: &mut SwiftState, host: &mut TestHost| {
                let mut vwt = vec![0_u8; VWT_BYTES];
                vwt[64..72].copy_from_slice(&24_u64.to_le_bytes());
                vwt[72..80].copy_from_slice(&32_u64.to_le_bytes());
                vwt[80..84].copy_from_slice(&align_mask.to_le_bytes());
                host.map(VWT, &vwt);
                let mut metadata = vec![0_u8; 16];
                metadata[0..8].copy_from_slice(&VWT.to_le_bytes());
                host.map(TYPE - 8, &metadata);
            }
        };
        let (result, x, state, host) = run("_swift_allocBox", &[TYPE], setup(7));
        assert_eq!(result.unwrap(), 0x1234);
        let (object, value) = (x[0], x[1]);
        assert_eq!(value, object + 16);
        assert_eq!(host.read_u64(object + 8).unwrap(), 3);
        let metadata = host.read_u64(object).unwrap();
        assert_eq!(state.runtime.boxes[&TYPE], metadata);
        assert_eq!(
            host.read_u64(metadata - 16).unwrap(),
            state.runtime.box_destroy
        );
        assert_eq!(
            host.read_u64(metadata - 8).unwrap(),
            state.data_symbol("_$sBoWV").unwrap()
        );
        assert_eq!(host.read_u64(metadata).unwrap(), 0x500);
        assert_eq!(read_u32(&host, metadata + 8).unwrap(), 16);
        assert_eq!(host.read_u64(metadata + 16).unwrap(), TYPE);
        assert!(is_native_object(&host, object));

        // A 32-byte aligned payload starts at offset 32 of a 32-byte aligned box.
        let (_, x, _, host) = run("_swift_allocBox", &[TYPE], setup(31));
        assert_eq!(x[1], x[0] + 32);
        assert_eq!(x[0] % 32, 0);
        assert_eq!(
            read_u32(&host, host.read_u64(x[0]).unwrap() + 8).unwrap(),
            32
        );
    }

    #[test]
    fn box_destroyer_destroys_the_value_then_frees_the_box() {
        const TYPE: u64 = 0x9300_0010;
        const VWT: u64 = 0x9400_0000;
        const DESTROY: u64 = 0x9500_0000;
        let (_, x, mut state, mut host) = run("_swift_allocBox", &[TYPE], |_, host| {
            let mut vwt = vec![0_u8; VWT_BYTES];
            vwt[8..16].copy_from_slice(&DESTROY.to_le_bytes());
            vwt[64..72].copy_from_slice(&8_u64.to_le_bytes());
            vwt[80..84].copy_from_slice(&7_u32.to_le_bytes());
            host.map(VWT, &vwt);
            host.map(TYPE - 8, &VWT.to_le_bytes());
        });
        let object = x[0];
        let mut x = [0; 32];
        x[20] = object;
        x[30] = 0x1234;
        let mut v = [[0; 16]; 32];
        let pc = state
            .call(&mut SwiftCall {
                name: BOX_DESTROY,
                x: &mut x,
                v: &mut v,
                sp: 0,
                tid: 0,
                host: &mut host,
            })
            .unwrap()
            .unwrap();
        assert_eq!(pc, DESTROY);
        assert_eq!(
            [x[0], x[1], x[30]],
            [object + 16, TYPE, SWIFT_CONTINUATION_RETURN]
        );
        assert!(state.runtime.allocations.contains_key(&object));
        host.write_u64(object + 8, 3 | IS_DEINITING).unwrap();
        assert_eq!(resume(&mut state, &mut host, &mut x).unwrap(), 0x1234);
        assert!(!state.runtime.allocations.contains_key(&object));
    }

    #[test]
    fn once_runs_the_initializer_then_marks_the_predicate() {
        const PREDICATE: u64 = 0x9600_0000;
        const INIT: u64 = 0x9700_0000;
        let (result, mut x, mut state, mut host) =
            run("_swift_once", &[PREDICATE, INIT, 0x55], |_, host| {
                host.map(PREDICATE, &[0; 8]);
            });
        assert_eq!(result.unwrap(), INIT);
        assert_eq!(x[0], 0x55, "the initializer receives the context");
        assert_eq!(x[30], SWIFT_CONTINUATION_RETURN);
        assert_eq!(host.read_u64(PREDICATE).unwrap(), 0);
        assert!(state.runtime.once_running.contains(&PREDICATE));
        assert_eq!(resume(&mut state, &mut host, &mut x).unwrap(), 0x1234);
        assert_eq!(x[30], 0x1234);
        assert_eq!(host.read_u64(PREDICATE).unwrap(), u64::MAX);
        assert!(state.runtime.once_running.is_empty());

        // A completed predicate returns straight away.
        let (result, _, _, _) = run("_swift_once", &[PREDICATE, INIT, 0], |_, host| {
            host.map(PREDICATE, &u64::MAX.to_le_bytes());
        });
        assert_eq!(result.unwrap(), 0x1234);

        // Re-entry while the initializer runs is a guest deadlock.
        let (result, _, _, _) = run("_swift_once", &[PREDICATE, INIT, 0], |state, host| {
            host.map(PREDICATE, &[0; 8]);
            state.runtime.once_running.insert(PREDICATE);
        });
        assert!(result.unwrap_err().contains("re-entered"));
    }

    #[test]
    fn isa_mask_and_os_version() {
        let (state, data) = SwiftState::install().unwrap();
        let host = TestHost::new(data);
        let mask = state.data_symbol("_swift_isaMask").unwrap();
        assert_eq!(host.read_u64(mask).unwrap(), 0x007f_ffff_ffff_fff8);

        let mut args = [0_u64; 9];
        args[8] = 0x9800_0000;
        let (result, _, _, host) =
            run("__swift_stdlib_operatingSystemVersion", &args, |_, host| {
                host.map(0x9800_0000, &[0xff; 24]);
            });
        assert_eq!(result.unwrap(), 0x1234);
        let words: Vec<u64> = (0..3)
            .map(|i| host.read_u64(0x9800_0000 + i * 8).unwrap())
            .collect();
        assert_eq!(words, [18, 5, 0]);
    }

    #[test]
    fn reference_value_witness_tables_have_the_abi_layout() {
        let (state, data) = SwiftState::install().unwrap();
        let host = TestHost::new(data);
        for (symbol, witnesses) in [
            ("_$sBoWV", NATIVE_WITNESSES),
            ("_$sBOWV", UNKNOWN_WITNESSES),
        ] {
            let table = state.data_symbol(symbol).unwrap();
            for (index, witness) in witnesses.iter().enumerate() {
                let entry = host.read_u64(table + index as u64 * 8).unwrap();
                assert_eq!(state.stubs[&entry], *witness);
            }
            assert_eq!(host.read_u64(table + 64).unwrap(), 8, "size");
            assert_eq!(host.read_u64(table + 72).unwrap(), 8, "stride");
            assert_eq!(read_u32(&host, table + 80).unwrap(), 0x0001_0007, "flags");
            assert_eq!(
                read_u32(&host, table + 84).unwrap(),
                0x7fff_ffff,
                "extra inhabitants"
            );
        }
    }

    #[test]
    fn native_witnesses_copy_and_destroy_with_refcounts() {
        const SLOTS: u64 = 0x9a00_0000;
        let setup = |slots: [u64; 2], refcount: u64| {
            move |_: &mut SwiftState, host: &mut TestHost| {
                native_object(host, refcount);
                host.map(
                    SLOTS,
                    &[slots[0].to_le_bytes(), slots[1].to_le_bytes()].concat(),
                );
            }
        };
        let slot = |host: &TestHost, index: u64| host.read_u64(SLOTS + index * 8).unwrap();

        for name in [
            "_$sBoWV.initializeWithCopy",
            "_$sBoWV.initializeBufferWithCopyOfBuffer",
        ] {
            let (result, x, _, host) = run(name, &[SLOTS, SLOTS + 8, 0], setup([0, OBJECT], 3));
            assert_eq!(result.unwrap(), 0x1234);
            assert_eq!([x[0], slot(&host, 0)], [SLOTS, OBJECT]);
            assert_eq!(bits(&host), 3 | STRONG_ONE);
        }

        let (_, _, _, host) = run(
            "_$sBoWV.destroy",
            &[SLOTS, 0],
            setup([OBJECT, 0], 3 | STRONG_ONE),
        );
        assert_eq!(bits(&host), 3);

        // Assigning a reference over itself retains then releases.
        let (_, x, _, host) = run(
            "_$sBoWV.assignWithCopy",
            &[SLOTS, SLOTS + 8, 0],
            setup([OBJECT, OBJECT], 3),
        );
        assert_eq!([x[0], slot(&host, 0), bits(&host)], [SLOTS, OBJECT, 3]);
        let (_, _, _, host) = run(
            "_$sBoWV.assignWithCopy",
            &[SLOTS, SLOTS + 8, 0],
            setup([0, OBJECT], 3),
        );
        assert_eq!(bits(&host), 3 | STRONG_ONE);

        let (_, x, _, host) = run(
            "_$sBoWV.initializeWithTake",
            &[SLOTS, SLOTS + 8, 0],
            setup([0, OBJECT], 3),
        );
        assert_eq!([x[0], slot(&host, 0), bits(&host)], [SLOTS, OBJECT, 3]);

        let (_, x, _, host) = run(
            "_$sBoWV.assignWithTake",
            &[SLOTS, SLOTS + 8, 0],
            setup([OBJECT, 0x10_0000_0000], 3 | STRONG_ONE),
        );
        assert_eq!(
            [x[0], slot(&host, 0), bits(&host)],
            [SLOTS, 0x10_0000_0000, 3]
        );
    }

    #[test]
    fn witness_enum_tags_use_pointer_extra_inhabitants() {
        const VALUE: u64 = 0x9b00_0000;
        let tag = |pointer: u64, extra: u8, empty: u64| {
            run(
                "_$sBoWV.getEnumTagSinglePayload",
                &[VALUE, empty, 0],
                move |_, host| {
                    host.map(VALUE, &[&pointer.to_le_bytes()[..], &[extra; 8]].concat());
                },
            )
            .1[0]
        };
        assert_eq!(
            tag(OBJECT << 8, 0, 1),
            0,
            "valid pointer is the payload case"
        );
        assert_eq!(tag(0, 0, 1), 1, "null is the first empty case");
        assert_eq!(tag(4, 0, 9), 5);
        assert_eq!(tag(3, 1, 0x8000_0001), 0x8000_0003, "extra tag byte case");

        let store = |which: u64, empty: u64| {
            let (_, _, _, host) = run(
                "_$sBOWV.storeEnumTagSinglePayload",
                &[VALUE, which, empty, 0],
                |_, host| {
                    host.map(VALUE, &[0xee; 16]);
                },
            );
            (
                host.read_u64(VALUE).unwrap(),
                host.read(VALUE + 8, 1).unwrap()[0],
            )
        };
        assert_eq!(
            store(0, 1),
            (0xeeee_eeee_eeee_eeee, 0xee),
            "payload case keeps the value"
        );
        assert_eq!(store(1, 1), (0, 0xee));
        assert_eq!(store(7, 9), (6, 0xee));
        assert_eq!(store(0, 0x8000_0001), (0xeeee_eeee_eeee_eeee, 0));
        assert_eq!(store(0x8000_0003, 0x8000_0001), (3, 1));
        // Stored tags read back.
        for (which, empty) in [(1, 1), (7, 9), (0x8000_0003, 0x8000_0001)] {
            let (stored, extra) = store(which, empty);
            assert_eq!(tag(stored, extra, empty) as u32, which as u32);
        }
    }

    #[test]
    fn unknown_object_witnesses_defer_objective_c_objects_to_the_simulator() {
        const SLOTS: u64 = 0x9a00_0000;
        const OBJC: u64 = 0x9c00_0000;
        let (result, mut x, mut state, mut host) = run(
            "_$sBOWV.assignWithCopy",
            &[SLOTS, SLOTS + 8, 0],
            |_, host| {
                native_object(host, 3 | STRONG_ONE);
                // An Objective-C object whose class is not Swift metadata.
                host.map(OBJC, &0x9d00_0000_u64.to_le_bytes());
                host.map(0x9d00_0000, &[0; 64]);
                host.map(SLOTS, &[OBJECT.to_le_bytes(), OBJC.to_le_bytes()].concat());
            },
        );
        // Retaining the Objective-C object goes through the simulator's stub.
        assert_eq!(result.unwrap(), state.runtime.unknown_retain);
        assert_eq!(state.stubs[&state.runtime.unknown_retain], UNKNOWN_RETAIN);
        assert_eq!(x[0], OBJC);
        assert_eq!(host.read_u64(SLOTS).unwrap(), OBJC);
        // Releasing the native old value happens inline on resume.
        assert_eq!(resume(&mut state, &mut host, &mut x).unwrap(), 0x1234);
        assert_eq!(x[0], SLOTS);
        assert_eq!(bits(&host), 3);

        let (result, _, state, _) = run("_$sBOWV.destroy", &[SLOTS, 0], |_, host| {
            host.map(OBJC, &0x9d00_0000_u64.to_le_bytes());
            host.map(0x9d00_0000, &[0; 64]);
            host.map(SLOTS, &OBJC.to_le_bytes());
        });
        assert_eq!(result.unwrap(), state.runtime.unknown_release);
    }

    #[test]
    fn error_retain_and_release_use_unknown_object_semantics() {
        const OBJC: u64 = 0x9c00_0000;
        let (result, x, _, host) = run("_swift_errorRetain", &[OBJECT], |_, host| {
            native_object(host, 3);
        });
        assert_eq!(result.unwrap(), 0x1234);
        assert_eq!(x[0], OBJECT);
        assert_eq!(bits(&host), 3 | STRONG_ONE);

        let (result, mut x, mut state, mut host) = run("_swift_errorRetain", &[OBJC], |_, host| {
            host.map(OBJC, &0x9d00_0000_u64.to_le_bytes());
            host.map(0x9d00_0000, &[0; 64]);
        });
        assert_eq!(result.unwrap(), state.runtime.unknown_retain);
        x[0] = 0xdead;
        assert_eq!(resume(&mut state, &mut host, &mut x).unwrap(), 0x1234);
        assert_eq!(x[0], OBJC, "swift_errorRetain returns the error");

        let (result, _, state, _) = run("_swift_errorRelease", &[OBJC], |_, host| {
            host.map(OBJC, &0x9d00_0000_u64.to_le_bytes());
            host.map(0x9d00_0000, &[0; 64]);
        });
        assert_eq!(result.unwrap(), state.runtime.unknown_release);
        run("_swift_errorRelease", &[0], |_, _| {}).0.unwrap();
    }

    #[test]
    fn unknown_and_bridge_retains_handle_native_objects_only() {
        const OBJC: u64 = 0x9c00_0000;
        let objc = |_: &mut SwiftState, host: &mut TestHost| {
            host.map(OBJC, &0x9d00_0000_u64.to_le_bytes());
            host.map(0x9d00_0000, &[0; 64]);
        };
        let (_, x, _, host) = run("_swift_unknownObjectRetain", &[OBJECT], |_, host| {
            native_object(host, 3);
        });
        assert_eq!([x[0], bits(&host)], [OBJECT, 3 | STRONG_ONE]);
        let (_, _, _, host) = run("_swift_unknownObjectRelease", &[OBJECT], |_, host| {
            native_object(host, 3 | STRONG_ONE);
        });
        assert_eq!(bits(&host), 3);
        let (result, _, _, _) = run("_swift_unknownObjectRetain", &[OBJC], objc);
        assert!(result.unwrap_err().starts_with("No Swift handler"));

        // A native bridge object with spare bits set.
        let (_, x, _, host) = run(
            "_swift_bridgeObjectRetain",
            &[OBJECT | 0x1000_0000_0000_0000],
            |_, host| native_object(host, 3),
        );
        assert_eq!(
            [x[0], bits(&host)],
            [OBJECT | 0x1000_0000_0000_0000, 3 | STRONG_ONE]
        );
        let (_, _, _, host) = run("_swift_bridgeObjectRelease", &[OBJECT], |_, host| {
            native_object(host, 3 | STRONG_ONE);
        });
        assert_eq!(bits(&host), 3);
        // Immortal strings and tagged pointers are negative: no-ops.
        run(
            "_swift_bridgeObjectRelease",
            &[0x8000_0000_9000_0000],
            |_, _| {},
        )
        .0
        .unwrap();
        run("_swift_bridgeObjectRetain", &[0], |_, _| {}).0.unwrap();
        // Objective-C bridge objects fall through to the simulator.
        let (result, _, _, _) = run("_swift_bridgeObjectRetain", &[OBJC | BRIDGE_OBJC_BIT], objc);
        assert!(result.unwrap_err().starts_with("No Swift handler"));
    }
}
