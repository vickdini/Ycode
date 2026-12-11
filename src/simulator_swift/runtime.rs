//! Object allocation, reference counting, weak and unowned references, boxes,
//! swift_once, and the value witness tables for builtin reference types.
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
//! An object whose low 32 bits are all set is immortal: it never changes and is
//! never freed.
//!
//! # Object lifetime
//!
//! As in `HeapObject.cpp`, the last strong release sets IsDeiniting and calls the
//! heap destroyer stored 16 bytes before the object's metadata, with the object in
//! x20 (and in x0, for host destroyers that read it there). For a class that is the
//! deallocating deinit, which runs `deinit`, destroys the stored properties, and
//! calls `swift_deallocClassInstance`; box and host-allocated objects have host
//! destroyers that do the same. The guest call runs as an [`Outcome::Call`], so
//! releases inside `deinit` nest naturally. The registers a `preserve_most` caller
//! may rely on (x0–x18 and x20) are restored when the destroyer returns.
//!
//! `swift_deallocClassInstance` frees memory that `swift_allocObject` returned once
//! only the implicit unowned reference of the strong references is left. Otherwise
//! it drops that implicit reference and the last `swift_unownedRelease` frees the
//! memory. Objects the group did not allocate (static objects, Objective-C
//! instances) are never freed here. Swift classes that inherit from `NSObject` use
//! Objective-C reference counting, so they reach the simulator's Objective-C
//! `retain`/`release` and never this group's release or dealloc path.
//!
//! # Weak references
//!
//! Weak references use a side table the host keeps instead of moving the object's
//! reference count out of line, so the inline bits above stay the only strong and
//! unowned counts and compiled code that reads them sees the usual values. The
//! first weak reference to an object allocates a 16-byte guest side-table entry
//! holding the object pointer. A weak slot stores the entry address with bit 0 set,
//! like the native marker of `WeakReferenceBits` on Objective-C platforms. Once the
//! object starts deiniting the entry no longer points at it, so weak loads return
//! nil; the entry is freed when the last weak reference to it is destroyed.
//! Objective-C objects stored through the `swift_unknownObjectWeak*` and
//! `swift_unknownObjectUnowned*` entry points are kept as plain pointers and
//! retained through the simulator's Objective-C reference counting; they follow
//! its rules and are not zeroed.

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
const UNOWNED_MAX: u64 = 0x7fff_ffff;
const UNOWNED_MASK: u64 = UNOWNED_MAX << UNOWNED_SHIFT;
const IS_DEINITING: u64 = 1 << 32;
const STRONG_SHIFT: u64 = 33;
const STRONG_ONE: u64 = 1 << STRONG_SHIFT;
const STRONG_MAX: u64 = 0x3fff_ffff;
const USE_SLOW_RC: u64 = 1 << 63;
const IMMORTAL_MASK: u64 = 0xffff_ffff;

/// The heap destroyer sits two words before a heap metadata's address point.
const METADATA_DESTROY_OFFSET: u64 = 16;
/// Bit 0 of a weak slot marks a native side-table entry.
const NATIVE_WEAK_MARKER: u64 = 1;
const SIDE_TABLE_BYTES: usize = 16;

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
pub(super) const POINTER_EXTRA_INHABITANTS: u32 = 0x7fff_ffff;

/// Value witness table layout.
pub(super) const VWT_SIZE_OFFSET: u64 = 64;
pub(super) const VWT_FLAGS_OFFSET: u64 = 80;
pub(super) const VWT_BYTES: usize = 88;
const VWT_ALIGNMENT_MASK: u32 = 0xff;
/// Alignment mask 7, non-POD, inline, bitwise takable.
pub(super) const REFERENCE_VWT_FLAGS: u32 = 0x0001_0007;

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
/// `Builtin.BridgeObject`: like an unknown reference, with the spare bits
/// masked off before reference counting.
const BRIDGE_WITNESSES: [&str; 8] = [
    "_$sBbWV.initializeBufferWithCopyOfBuffer",
    "_$sBbWV.destroy",
    "_$sBbWV.initializeWithCopy",
    "_$sBbWV.assignWithCopy",
    "_$sBbWV.initializeWithTake",
    "_$sBbWV.assignWithTake",
    "_$sBbWV.getEnumTagSinglePayload",
    "_$sBbWV.storeEnumTagSinglePayload",
];
const BOX_DESTROY: &str = "_swift_allocBox.destroy";
const UNKNOWN_RETAIN: &str = "_swift_unknownObjectRetain";
const UNKNOWN_RELEASE: &str = "_swift_unknownObjectRelease";

/// `swift_weak*` and `swift_unknownObjectWeak*` entry points, after the prefix.
const WEAK_OPERATIONS: [&str; 9] = [
    "Init",
    "Assign",
    "LoadStrong",
    "TakeStrong",
    "Destroy",
    "CopyInit",
    "TakeInit",
    "CopyAssign",
    "TakeAssign",
];
/// `swift_unknownObjectUnowned*` entry points, after the prefix.
const UNOWNED_OPERATIONS: [&str; 10] = [
    "Init",
    "Assign",
    "LoadStrong",
    "TakeStrong",
    "Destroy",
    "CopyInit",
    "TakeInit",
    "CopyAssign",
    "TakeAssign",
    "IsEqual",
];

/// The object `YCODE_TRACE_RC` names, whose Swift reference counting is logged.
fn trace_rc() -> Option<u64> {
    static TRACE: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *TRACE.get_or_init(|| {
        std::env::var("YCODE_TRACE_RC")
            .ok()
            .and_then(|text| u64::from_str_radix(text.trim_start_matches("0x"), 16).ok())
    })
}

/// The message `swift_abortRetainUnowned` reports.
fn unowned_after_dealloc(object: u64) -> String {
    format!(
        "Fatal error: Attempted to read an unowned reference but object {object:#x} was already deallocated"
    )
}

/// A host-side weak reference side-table entry.
struct SideTable {
    /// The referenced object, or 0 once it started deiniting.
    object: u64,
    /// Weak references to this entry.
    weak: u64,
}

#[derive(Default)]
pub struct State {
    /// Objects this group allocated, mapped to the heap block that holds them.
    allocations: BTreeMap<u64, u64>,
    /// Weak side-table entries by guest address.
    side_tables: BTreeMap<u64, SideTable>,
    /// The side-table entry of each live object that has had a weak reference.
    side_table_of: BTreeMap<u64, u64>,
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
    reference_vwt(data, "_$sBbWV", &BRIDGE_WITNESSES);
    raw_pointer_vwt(data);
    state.runtime.box_destroy = data.stub(BOX_DESTROY);
    state.runtime.unknown_retain = data.stub(UNKNOWN_RETAIN);
    state.runtime.unknown_release = data.stub(UNKNOWN_RELEASE);
}

/// `Builtin.RawPointer`'s value witnesses: a plain word copied like an `Int`,
/// with a pointer's extra inhabitants.
fn raw_pointer_vwt(data: &mut SwiftData) {
    const COPIES: [&str; 6] = [
        "_$sSiWV.initializeBufferWithCopyOfBuffer",
        "_$sSiWV.destroy",
        "_$sSiWV.initializeWithCopy",
        "_$sSiWV.assignWithCopy",
        "_$sSiWV.initializeWithTake",
        "_$sSiWV.assignWithTake",
    ];
    let table = data.symbol("_$sBpWV", VWT_BYTES);
    let tags = &NATIVE_WITNESSES[6..];
    for (index, witness) in COPIES.iter().chain(tags).enumerate() {
        let stub = data.stub(witness);
        data.set_u64(table + index as u64 * 8, stub);
    }
    data.set_u64(table + VWT_SIZE_OFFSET, 8);
    data.set_u64(table + VWT_SIZE_OFFSET + 8, 8);
    // Alignment mask 7, POD, inline, bitwise takable.
    data.set_u32(table + VWT_FLAGS_OFFSET, 7);
    data.set_u32(table + VWT_FLAGS_OFFSET + 4, POINTER_EXTRA_INHABITANTS);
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
    if let Some(index) = BRIDGE_WITNESSES.iter().position(|w| *w == name) {
        return Some(bridge_witness(state, call, index));
    }
    if let Some(operation) = name
        .strip_prefix("_swift_unknownObjectWeak")
        .or_else(|| name.strip_prefix("_swift_weak"))
        .filter(|operation| WEAK_OPERATIONS.contains(operation))
    {
        return Some(weak(state, call, operation));
    }
    if let Some(operation) = name
        .strip_prefix("_swift_unknownObjectUnowned")
        .filter(|operation| UNOWNED_OPERATIONS.contains(operation))
    {
        return Some(unknown_unowned(state, call, operation));
    }
    let [a, b] = [call.x[0], call.x[1]];
    if trace_rc() == Some(a) && (name.contains("etain") || name.contains("elease")) {
        eprintln!(
            "[ycode-rc] {name} {a:#x} bits={:#x} lr={:#x}",
            call.host.read_u64(a + 8).unwrap_or(0),
            call.x[30]
        );
    }
    Some(match name {
        "_swift_allocObject" => alloc_object(state, call),
        // static UnsafeMutablePointer<T>.allocate(capacity:): x0 count, x1 T.
        "_$sSp8allocate8capacitySpyxGSi_tFZ" => (|| {
            let table = call.host.read_u64(call.x[1] - 8)?;
            let stride = call.host.read_u64(table + VWT_SIZE_OFFSET + 8)?.max(1);
            let bytes = stride
                .checked_mul(call.x[0])
                .filter(|bytes| *bytes <= 1 << 30)
                .ok_or("UnsafeMutablePointer.allocate(capacity:) is too large.")?;
            call.x[0] = call.host.alloc(bytes.max(1) as usize)?;
            Ok(Outcome::Return)
        })(),
        // UnsafeMutablePointer<T>.deallocate(): x0 self, x1 T.
        "_$sSp10deallocateyyF" => call.host.free(call.x[0]).map(|()| Outcome::Return),
        // (metadata, object): a class instance the compiler promoted to the
        // stack. As the runtime's `initForNotFreeing`, it starts with an extra
        // unowned reference, so its final release runs deinit but never frees
        // the stack memory.
        "_swift_initStackObject" => (|| {
            call.host.write_u64(b, a)?;
            call.host
                .write_u64(b + 8, abi::INITIAL_REFCOUNT + (1 << UNOWNED_SHIFT))?;
            call.x[0] = b;
            Ok(Outcome::Return)
        })(),
        // (object, metadata, size, align mask): the instance an initializer
        // gave up on, such as `self` before a delegating `self.init` replaced
        // it with a new allocation. Its stored properties may be uninitialized,
        // so nothing is destroyed; the memory stays allocated.
        "_swift_deallocPartialClassInstance" => Ok(Outcome::Return),
        // Marks the object as deinitializing before its deinit runs.
        "_swift_setDeallocating" => (|| {
            let bits = call.host.read_u64(a + 8)?;
            call.host.write_u64(a + 8, bits | IS_DEINITING)?;
            Ok(Outcome::Return)
        })(),
        // (size, alignment mask): the guest heap aligns to 16 bytes.
        "_swift_slowAlloc" if b < 16 || b == u64::MAX => {
            usize::try_from(a)
                .map_err(|_| "swift_slowAlloc size overflow.".to_owned())
                .and_then(|size| call.host.alloc(size))
                .map(|address| {
                    call.x[0] = address;
                    Outcome::Return
                })
        }
        "_swift_slowDealloc" => call.host.free(a).map(|()| Outcome::Return),
        // `UnsafeMutableBufferPointer(start:count:)`: (start, count, Element).
        "_$sSr5start5countSryxGSpyxGSg_SitcfC" => Ok(Outcome::Return),
        "_swift_retain" | "_swift_nonatomic_retain" => {
            retain(call.host, a).map(|()| Outcome::Return)
        }
        "_swift_retain_n" | "_swift_nonatomic_retain_n" => {
            retain_n(call.host, a, b).map(|()| Outcome::Return)
        }
        "_swift_release" | "_swift_nonatomic_release" => {
            refcount_ops(state, call, false, None, &[(RELEASE, a)])
        }
        "_swift_release_n" | "_swift_nonatomic_release_n" => {
            if b > STRONG_MAX + 1 {
                return Some(Err(format!("swift_release_n of {b} references.")));
            }
            refcount_ops(state, call, false, None, &[(release_n_op(b), a)])
        }
        "_swift_deallocObject"
        | "_swift_deallocClassInstance"
        | "_swift_deallocUninitializedObject" => {
            dealloc_object(state, call.host, a).map(|()| Outcome::Return)
        }
        "_swift_unownedRetain" => unowned_retain(call.host, a, 1).map(|()| Outcome::Return),
        "_swift_unownedRetain_n" => unowned_retain(call.host, a, b).map(|()| Outcome::Return),
        "_swift_unownedRelease" => {
            unowned_release(state, call.host, a, 1).map(|()| Outcome::Return)
        }
        "_swift_unownedRelease_n" => {
            unowned_release(state, call.host, a, b).map(|()| Outcome::Return)
        }
        "_swift_unownedRetainStrong" => {
            unowned_retain_strong(call.host, a).map(|()| Outcome::Return)
        }
        "_swift_unownedRetainStrongAndRelease" => unowned_retain_strong(call.host, a)
            .and_then(|()| unowned_release(state, call.host, a, 1))
            .map(|()| Outcome::Return),
        "_swift_unownedCheck" => unowned_check(call.host, a).map(|()| Outcome::Return),
        "_swift_retainCount" => refcount_query(call, |bits| {
            if bits & IS_DEINITING != 0 {
                0
            } else {
                ((bits >> STRONG_SHIFT) & STRONG_MAX) + 1
            }
        }),
        "_swift_unownedRetainCount" => refcount_query(call, |bits| {
            ((bits & UNOWNED_MASK) >> UNOWNED_SHIFT).saturating_sub(1)
        }),
        "_swift_isDeallocating" => refcount_query(call, |bits| u64::from(bits & IS_DEINITING != 0)),
        "_swift_weakRetainCount" => {
            call.x[0] = state
                .runtime
                .side_table_of
                .get(&a)
                .map_or(0, |entry| state.runtime.side_tables[entry].weak);
            Ok(Outcome::Return)
        }
        "_swift_isUniquelyReferenced_native" | "_swift_isUniquelyReferenced_nonNull_native" => {
            unique(call, a, uniquely_referenced(call.host, a))
        }
        "_swift_isUniquelyReferenced"
        | "_swift_isUniquelyReferenced_nonNull"
        | "_swift_isUniquelyReferencedNonObjC"
        | "_swift_isUniquelyReferencedNonObjC_nonNull" => {
            let unique_native = is_native_object(call.host, a) && uniquely_referenced(call.host, a);
            unique(call, a, unique_native)
        }
        "_swift_isUniquelyReferencedNonObjC_nonNull_bridgeObject" => {
            let unique_native = (a as i64) > 0
                && a & BRIDGE_OBJC_BIT == 0
                && uniquely_referenced(call.host, a & !BRIDGE_SPARE_BITS);
            unique(call, a, unique_native)
        }
        "_swift_allocBox" => alloc_box(state, call),
        BOX_DESTROY => destroy_box(call),
        // On Darwin a Swift error is an Objective-C object (NSError or a native
        // Swift error box), so these behave like swift_unknownObjectRetain.
        "_swift_errorRetain" => refcount_ops(state, call, true, Some(a), &[(RETAIN, a)]),
        "_swift_errorRelease" => refcount_ops(state, call, true, None, &[(RELEASE, a)]),
        // Native Swift objects passed as AnyObject. Objective-C objects fall through
        // to the simulator's Objective-C reference counting.
        UNKNOWN_RETAIN | UNKNOWN_RELEASE => {
            if !is_native_object(call.host, a) {
                return None;
            }
            if name == UNKNOWN_RETAIN {
                retain(call.host, a).map(|()| Outcome::Return)
            } else {
                refcount_ops(state, call, false, None, &[(RELEASE, a)])
            }
        }
        "_swift_bridgeObjectRetain" | "_swift_bridgeObjectRelease" => {
            if a as i64 >= 0 && a & BRIDGE_OBJC_BIT != 0 {
                return None;
            }
            // Negative values are tagged pointers or immortal strings: no-ops.
            let object = if a as i64 > 0 {
                a & !BRIDGE_SPARE_BITS
            } else {
                0
            };
            if name == "_swift_bridgeObjectRetain" {
                retain(call.host, object).map(|()| Outcome::Return)
            } else {
                refcount_ops(state, call, false, None, &[(RELEASE, object)])
            }
        }
        // (object, count). Objective-C objects fall through as above.
        "_swift_bridgeObjectRetain_n" | "_swift_bridgeObjectRelease_n" => {
            if a as i64 >= 0 && a & BRIDGE_OBJC_BIT != 0 {
                return None;
            }
            let object = if a as i64 > 0 {
                a & !BRIDGE_SPARE_BITS
            } else {
                0
            };
            if name == "_swift_bridgeObjectRetain_n" {
                retain_n(call.host, object, b).map(|()| Outcome::Return)
            } else {
                if b > STRONG_MAX + 1 {
                    return Some(Err(format!("swift_bridgeObjectRelease_n of {b} references.")));
                }
                refcount_ops(state, call, false, None, &[(release_n_op(b), object)])
            }
        }
        // Dynamic exclusivity checks in debug builds. The simulator does not
        // enforce exclusivity; the access record buffer stays untouched.
        "_swift_beginAccess" | "_swift_endAccess" => Ok(Outcome::Return),
        // Debug builds check that a non-escaping closure (for example the one
        // `DispatchQueue.sync` takes) did not escape. The simulator does not track
        // that, so it reports no escape.
        "_swift_isEscapingClosureAtFileLocation" => {
            call.x[0] = 0;
            Ok(Outcome::Return)
        }
        // Objective-C classes are realized when the simulator loads them.
        "_swift_getInitializedObjCClass" => Ok(Outcome::Return),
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

/// Reads the inline reference count of an object the runtime may change, or
/// `None` for null, tagged, and immortal objects, which reference counting ignores.
fn mutable_bits(host: &dyn SwiftHost, object: u64) -> Result<Option<u64>, String> {
    // The runtime ignores null and negative (tagged) pointers.
    if object as i64 <= 0 {
        return Ok(None);
    }
    // A Foundation object Ycode keeps on the host has no memory to count in;
    // its references are counted with the object.
    let Some(bits) = host
        .read(object + 8, 8)
        .and_then(|bytes| bytes.first_chunk::<8>().copied())
        .map(u64::from_le_bytes)
    else {
        return Ok(None);
    };
    if bits & IMMORTAL_MASK == IMMORTAL_MASK {
        return Ok(None);
    }
    if bits & USE_SLOW_RC != 0 {
        return Err(format!(
            "Swift object {object:#x} uses a reference count side table, which the simulator does not support."
        ));
    }
    Ok(Some(bits))
}

/// `swift_retain`: adds one strong reference to a native object.
pub fn retain(host: &mut dyn SwiftHost, object: u64) -> Result<(), String> {
    retain_n(host, object, 1)
}

/// `swift_retain_n`. Deiniting objects may still be retained, as in the real
/// runtime; that does not resurrect them.
fn retain_n(host: &mut dyn SwiftHost, object: u64, count: u64) -> Result<(), String> {
    let Some(bits) = mutable_bits(host, object)? else {
        return Ok(());
    };
    if ((bits >> STRONG_SHIFT) & STRONG_MAX).saturating_add(count) > STRONG_MAX {
        return Err(format!(
            "Swift object {object:#x} was retained too many times."
        ));
    }
    host.write_u64(object + 8, bits + count * STRONG_ONE)
}

/// Drops `count` strong references. When the last one goes the object is marked
/// deiniting, weak references to it start reading nil, and the heap destroyer the
/// caller must run is returned.
fn release(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    object: u64,
    count: u64,
) -> Result<Option<u64>, String> {
    let Some(bits) = mutable_bits(host, object)? else {
        return Ok(None);
    };
    if count == 0 {
        return Ok(None);
    }
    let extra = (bits >> STRONG_SHIFT) & STRONG_MAX;
    if extra >= count {
        host.write_u64(object + 8, bits - count * STRONG_ONE)?;
        return Ok(None);
    }
    if bits & IS_DEINITING != 0 || extra + 1 != count {
        return Err(format!("Swift object {object:#x} was over-released."));
    }
    host.write_u64(
        object + 8,
        (bits & !(STRONG_MAX << STRONG_SHIFT)) | IS_DEINITING,
    )?;
    detach_side_table(state, host, object)?;
    let metadata = host.read_u64(object)? & ISA_MASK;
    let destroy = host
        .read_u64(metadata.wrapping_sub(METADATA_DESTROY_OFFSET))
        .map_err(|_| {
            format!("Swift object {object:#x} has no heap destroyer before metadata {metadata:#x}.")
        })?;
    if destroy == 0 {
        return Err(format!(
            "Swift object {object:#x} has a null heap destroyer in metadata {metadata:#x}."
        ));
    }
    Ok(Some(destroy))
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

/// `RefCounts::isUniquelyReferenced`: one strong reference, not immortal.
fn uniquely_referenced(host: &dyn SwiftHost, object: u64) -> bool {
    object as i64 > 0
        && host
            .read_u64(object + 8)
            .is_ok_and(|bits| bits & USE_SLOW_RC == 0 && (bits >> STRONG_SHIFT) & STRONG_MAX == 0)
}

fn unique(call: &mut SwiftCall<'_>, object: u64, unique: bool) -> Result<Outcome, String> {
    call.x[0] = u64::from(object != 0 && unique);
    Ok(Outcome::Return)
}

/// Returns a value computed from the reference count of the object in x0, or 0
/// for null and tagged pointers.
fn refcount_query(call: &mut SwiftCall<'_>, value: impl Fn(u64) -> u64) -> Result<Outcome, String> {
    let object = call.x[0];
    call.x[0] = if object as i64 > 0 {
        value(call.host.read_u64(object + 8)?)
    } else {
        0
    };
    Ok(Outcome::Return)
}

fn alloc_object(state: &mut SwiftState, call: &mut SwiftCall<'_>) -> Result<Outcome, String> {
    let [metadata, size, align_mask] = [call.x[0], call.x[1], call.x[2]];
    call.x[0] = allocate(state, call.host, metadata, size, align_mask)?;
    Ok(Outcome::Return)
}

pub(super) fn allocate(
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

/// `swift_deallocObject`: frees an object this group allocated once no unowned
/// references remain. Outstanding unowned references keep the memory, and the last
/// `swift_unownedRelease` frees it. Objects from elsewhere (static objects,
/// Objective-C allocations) are left alone.
pub(super) fn dealloc_object(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    object: u64,
) -> Result<(), String> {
    if !state.runtime.allocations.contains_key(&object) {
        return Ok(());
    }
    release_implicit_unowned(state, host, object, None)
}

/// Deallocation for heap objects whose metadata is private to the host, such as
/// array storage: like [`dealloc_object`], but an object `swift_allocObject` did
/// not return is a block from `SwiftHost::alloc` and is freed directly.
pub(super) fn dealloc_host_object(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    object: u64,
) -> Result<(), String> {
    let block = (!state.runtime.allocations.contains_key(&object)).then_some(object);
    release_implicit_unowned(state, host, object, block)
}

/// Drops the unowned reference the strong references held collectively and frees
/// the object if it was the last. `block` is the heap block of an object outside
/// `allocations`.
fn release_implicit_unowned(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    object: u64,
    block: Option<u64>,
) -> Result<(), String> {
    let bits = host.read_u64(object + 8)?;
    if bits & IMMORTAL_MASK == IMMORTAL_MASK {
        return Ok(());
    }
    if bits & USE_SLOW_RC == 0 && (bits & UNOWNED_MASK) >> UNOWNED_SHIFT > 1 {
        return host.write_u64(object + 8, bits - (1 << UNOWNED_SHIFT));
    }
    free_object(state, host, object, block)
}

fn free_object(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    object: u64,
    block: Option<u64>,
) -> Result<(), String> {
    detach_side_table(state, host, object)?;
    match state.runtime.allocations.remove(&object).or(block) {
        Some(base) => host.free(base),
        None => Ok(()),
    }
}

/// `swift_unownedRetain_n`.
fn unowned_retain(host: &mut dyn SwiftHost, object: u64, count: u64) -> Result<(), String> {
    let Some(bits) = mutable_bits(host, object)? else {
        return Ok(());
    };
    if ((bits & UNOWNED_MASK) >> UNOWNED_SHIFT).saturating_add(count) > UNOWNED_MAX {
        return Err(format!(
            "Swift object {object:#x} has too many unowned references."
        ));
    }
    host.write_u64(object + 8, bits + (count << UNOWNED_SHIFT))
}

/// `swift_unownedRelease_n`. The strong references hold one unowned reference
/// between them, so the count reaches zero only after `swift_deallocObject`; then
/// the memory is freed.
fn unowned_release(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    object: u64,
    count: u64,
) -> Result<(), String> {
    let Some(bits) = mutable_bits(host, object)? else {
        return Ok(());
    };
    let unowned = (bits & UNOWNED_MASK) >> UNOWNED_SHIFT;
    if unowned > count {
        return host.write_u64(object + 8, bits - (count << UNOWNED_SHIFT));
    }
    if unowned < count || bits & IS_DEINITING == 0 {
        return Err(format!(
            "Swift object {object:#x} had its unowned references over-released."
        ));
    }
    host.write_u64(object + 8, bits & !UNOWNED_MASK)?;
    free_object(state, host, object, None)
}

/// `swift_unownedRetainStrong`: a strong retain that fails once the object is
/// deiniting.
fn unowned_retain_strong(host: &mut dyn SwiftHost, object: u64) -> Result<(), String> {
    unowned_check(host, object)?;
    retain(host, object)
}

/// `swift_unownedCheck`.
fn unowned_check(host: &dyn SwiftHost, object: u64) -> Result<(), String> {
    if object as i64 > 0 && host.read_u64(object + 8)? & IS_DEINITING != 0 {
        let class = host
            .read_u64(object)
            .and_then(|isa| host.class_name(isa & ISA_MASK))
            .map(|name| String::from_utf8_lossy(&name).into_owned())
            .unwrap_or_default();
        return Err(format!("{} ({class})", unowned_after_dealloc(object)));
    }
    Ok(())
}

/// Stops weak references reading `object`: it is deiniting or freed.
fn detach_side_table(
    state: &mut SwiftState,
    host: &mut dyn SwiftHost,
    object: u64,
) -> Result<(), String> {
    let Some(entry) = state.runtime.side_table_of.remove(&object) else {
        return Ok(());
    };
    host.write_u64(entry, 0)?;
    let table = state
        .runtime
        .side_tables
        .get_mut(&entry)
        .ok_or("Swift weak side table is missing.")?;
    table.object = 0;
    if table.weak == 0 {
        state.runtime.side_tables.remove(&entry);
        host.free(entry)?;
    }
    Ok(())
}

/// The value to store in a weak slot that refers to `object`, adding a weak
/// reference. Deiniting objects give nil, as `formWeakReference` does; objects
/// that do not use native reference counting are stored as they are.
fn weak_form(state: &mut SwiftState, host: &mut dyn SwiftHost, object: u64) -> Result<u64, String> {
    if object as i64 <= 0 {
        return Ok(0);
    }
    if !is_native_object(host, object) {
        return Ok(object);
    }
    if host.read_u64(object + 8)? & IS_DEINITING != 0 {
        return Ok(0);
    }
    let entry = match state.runtime.side_table_of.get(&object) {
        Some(&entry) => entry,
        None => {
            let entry = host.alloc(SIDE_TABLE_BYTES)?;
            host.write_u64(entry, object)?;
            state.runtime.side_table_of.insert(object, entry);
            state
                .runtime
                .side_tables
                .insert(entry, SideTable { object, weak: 0 });
            entry
        }
    };
    let table = state.runtime.side_tables.get_mut(&entry).unwrap();
    table.weak += 1;
    Ok(entry | NATIVE_WEAK_MARKER)
}

/// The side-table entry a weak slot value refers to.
fn weak_entry(state: &SwiftState, value: u64) -> Option<u64> {
    let entry = value & !NATIVE_WEAK_MARKER;
    (value & NATIVE_WEAK_MARKER != 0 && state.runtime.side_tables.contains_key(&entry))
        .then_some(entry)
}

/// Copies a weak slot value, adding a weak reference to its entry. A reference to
/// an object that already deinited copies as nil.
fn weak_copy(state: &mut SwiftState, value: u64) -> u64 {
    match weak_entry(state, value) {
        Some(entry) => {
            let table = state.runtime.side_tables.get_mut(&entry).unwrap();
            if table.object == 0 {
                0
            } else {
                table.weak += 1;
                value
            }
        }
        None => value,
    }
}

/// Drops the weak reference a slot value holds.
fn weak_drop(state: &mut SwiftState, host: &mut dyn SwiftHost, value: u64) -> Result<(), String> {
    let Some(entry) = weak_entry(state, value) else {
        return Ok(());
    };
    let table = state.runtime.side_tables.get_mut(&entry).unwrap();
    table.weak = table
        .weak
        .checked_sub(1)
        .ok_or("Swift weak reference over-released.")?;
    if table.weak == 0 && table.object == 0 {
        state.runtime.side_tables.remove(&entry);
        host.free(entry)?;
    }
    Ok(())
}

/// The object a weak slot value refers to, or 0, and whether it is native.
fn weak_target(state: &SwiftState, value: u64) -> (u64, bool) {
    match weak_entry(state, value) {
        Some(entry) => (state.runtime.side_tables[&entry].object, true),
        None => (value, false),
    }
}

/// `swift_weak*` and `swift_unknownObjectWeak*`, named by the part after the
/// prefix. Arguments follow `WeakReference.h`: the slot, then a value or a source.
fn weak(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    operation: &str,
) -> Result<Outcome, String> {
    let [a, b] = [call.x[0], call.x[1]];
    match operation {
        // (ref, value) -> ref
        "Init" | "Assign" => {
            let old = if operation == "Assign" {
                Some(call.host.read_u64(a)?)
            } else {
                None
            };
            let new = weak_form(state, call.host, b)?;
            call.host.write_u64(a, new)?;
            if let Some(old) = old {
                weak_drop(state, call.host, old)?;
            }
        }
        // (ref) -> +1 object or null
        "LoadStrong" | "TakeStrong" => {
            let value = call.host.read_u64(a)?;
            let (object, native) = weak_target(state, value);
            if operation == "TakeStrong" {
                call.host.write_u64(a, 0)?;
            }
            if native && object != 0 {
                retain(call.host, object)?;
            }
            if operation == "TakeStrong" {
                weak_drop(state, call.host, value)?;
            }
            if !native && object != 0 {
                return refcount_ops(state, call, true, Some(object), &[(RETAIN, object)]);
            }
            call.x[0] = object;
            return Ok(Outcome::Return);
        }
        "Destroy" => {
            let value = call.host.read_u64(a)?;
            call.host.write_u64(a, 0)?;
            weak_drop(state, call.host, value)?;
        }
        // (dest, src) -> dest
        "CopyInit" | "TakeInit" | "CopyAssign" | "TakeAssign" => {
            let old = if operation.ends_with("Assign") {
                Some(call.host.read_u64(a)?)
            } else {
                None
            };
            let source = call.host.read_u64(b)?;
            let take = operation.starts_with("Take");
            if a == b || (old == Some(source) && !take) {
                return Ok(Outcome::Return);
            }
            let value = if take {
                source
            } else {
                weak_copy(state, source)
            };
            call.host.write_u64(a, value)?;
            if take && a != b {
                call.host.write_u64(b, 0)?;
            }
            if let Some(old) = old {
                weak_drop(state, call.host, old)?;
            }
        }
        _ => {
            return Err(format!(
                "Unsupported Swift weak reference operation {operation}."
            ));
        }
    }
    Ok(Outcome::Return)
}

/// `swift_unknownObjectUnowned*`. A slot holds the object; native objects carry an
/// unowned reference, Objective-C objects are plain pointers.
fn unknown_unowned(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    operation: &str,
) -> Result<Outcome, String> {
    let [a, b] = [call.x[0], call.x[1]];
    let retain_unowned = |host: &mut dyn SwiftHost, object: u64| -> Result<(), String> {
        if is_native_object(host, object) {
            unowned_retain(host, object, 1)?;
        }
        Ok(())
    };
    let release_unowned =
        |state: &mut SwiftState, host: &mut dyn SwiftHost, object: u64| -> Result<(), String> {
            if is_native_object(host, object) {
                unowned_release(state, host, object, 1)?;
            }
            Ok(())
        };
    match operation {
        // (ref, value) -> ref
        "Init" => {
            call.host.write_u64(a, b)?;
            retain_unowned(call.host, b)?;
        }
        "Assign" => {
            let old = call.host.read_u64(a)?;
            if old != b {
                retain_unowned(call.host, b)?;
                call.host.write_u64(a, b)?;
                release_unowned(state, call.host, old)?;
            }
        }
        // (ref) -> +1 object
        "LoadStrong" | "TakeStrong" => {
            let object = call.host.read_u64(a)?;
            if !is_native_object(call.host, object) {
                if object as i64 <= 0 {
                    call.x[0] = object;
                    return Ok(Outcome::Return);
                }
                return refcount_ops(state, call, true, Some(object), &[(RETAIN, object)]);
            }
            unowned_retain_strong(call.host, object)?;
            if operation == "TakeStrong" {
                unowned_release(state, call.host, object, 1)?;
            }
            call.x[0] = object;
            return Ok(Outcome::Return);
        }
        "Destroy" => {
            let object = call.host.read_u64(a)?;
            release_unowned(state, call.host, object)?;
        }
        // (dest, src) -> dest
        "CopyInit" | "TakeInit" | "CopyAssign" | "TakeAssign" => {
            let old = if operation.ends_with("Assign") {
                Some(call.host.read_u64(a)?)
            } else {
                None
            };
            let source = call.host.read_u64(b)?;
            if old == Some(source) {
                if operation == "TakeAssign" && a != b {
                    // The destination keeps its reference; drop the source's.
                    release_unowned(state, call.host, source)?;
                }
                return Ok(Outcome::Return);
            }
            if operation.starts_with("Copy") {
                retain_unowned(call.host, source)?;
            }
            call.host.write_u64(a, source)?;
            if let Some(old) = old {
                release_unowned(state, call.host, old)?;
            }
        }
        // (ref, value) -> bool
        "IsEqual" => {
            call.x[0] = u64::from(call.host.read_u64(a)? == b);
            return Ok(Outcome::Return);
        }
        _ => {
            return Err(format!(
                "Unsupported Swift unowned reference operation {operation}."
            ));
        }
    }
    Ok(Outcome::Return)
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

/// Reference count operations: the low bit is the kind, the rest the count.
pub(super) const RETAIN: u64 = 2;
pub(super) const RELEASE: u64 = 3;

fn release_n_op(count: u64) -> u64 {
    (count << 1) | 1
}

/// Registers saved around guest destroyers: x0–x18, then x20. A caller of
/// `swift_release` may use the `preserve_most` convention, and the destroyer
/// receives the object in x20.
const SAVED_REGISTERS: usize = 20;

fn save_registers(x: &[u64; 32]) -> Vec<u64> {
    let mut saved = x[..19].to_vec();
    saved.push(x[20]);
    saved
}

fn restore_registers(x: &mut [u64; 32], saved: &[u64]) {
    x[..19].copy_from_slice(&saved[..19]);
    x[20] = saved[19];
}

/// Applies reference count operations in order, then returns `result` in x0.
/// With `unknown` set, objects that are not native Swift objects go through the
/// simulator's Objective-C reference counting via a guest call to its stub. A
/// release that frees a native object calls its heap destroyer first.
pub(super) fn refcount_ops(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    unknown: bool,
    result: Option<u64>,
    ops: &[(u64, u64)],
) -> Result<Outcome, String> {
    let saved = save_registers(call.x);
    run_refcount_ops(state, call, &saved, unknown, result, ops)
}

fn run_refcount_ops(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    saved: &[u64],
    unknown: bool,
    result: Option<u64>,
    ops: &[(u64, u64)],
) -> Result<Outcome, String> {
    for (index, &(op, object)) in ops.iter().enumerate() {
        let count = op >> 1;
        let is_retain = op & 1 == 0;
        let guest_call = if unknown && object as i64 > 0 && !is_native_object(call.host, object) {
            let stub = if is_retain {
                state.runtime.unknown_retain
            } else {
                state.runtime.unknown_release
            };
            Some((stub, None))
        } else if is_retain {
            retain_n(call.host, object, count)?;
            None
        } else {
            release(state, call.host, object, count)?.map(|destroy| (destroy, Some(object)))
        };
        if let Some((target, context)) = guest_call {
            let mut data = saved.to_vec();
            data.extend([
                u64::from(unknown),
                u64::from(result.is_some()),
                result.unwrap_or(0),
            ]);
            data.extend(
                ops[index + 1..]
                    .iter()
                    .flat_map(|&(op, object)| [op, object]),
            );
            return Ok(Outcome::Call {
                target,
                args: vec![object],
                context,
                resume: resume_refcount_ops,
                data,
            });
        }
    }
    restore_registers(call.x, saved);
    if let Some(result) = result {
        call.x[0] = result;
    }
    Ok(Outcome::Return)
}

fn resume_refcount_ops(
    state: &mut SwiftState,
    call: &mut SwiftCall<'_>,
    data: &[u64],
) -> Result<Outcome, String> {
    let (saved, rest) = data.split_at(SAVED_REGISTERS);
    restore_registers(call.x, saved);
    let unknown = rest[0] != 0;
    let result = (rest[1] != 0).then_some(rest[2]);
    let ops: Vec<(u64, u64)> = rest[3..]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[op, object]| (op, object))
        .collect();
    run_refcount_ops(state, call, saved, unknown, result, &ops)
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

/// A `Builtin.BridgeObject` value witness: the unknown-object witness, with
/// the referenced object's spare bits masked off for reference counting.
fn bridge_witness(state: &mut SwiftState, call: &mut SwiftCall<'_>, index: usize) -> Result<Outcome, String> {
    let strip = |value: u64| {
        if value as i64 > 0 {
            value & !BRIDGE_SPARE_BITS
        } else {
            0
        }
    };
    let [a, b] = [call.x[0], call.x[1]];
    let ops: Vec<(u64, u64)> = match index {
        0 | 2 => {
            let value = call.host.read_u64(b)?;
            call.host.write_u64(a, value)?;
            vec![(RETAIN, strip(value))]
        }
        1 => vec![(RELEASE, strip(call.host.read_u64(a)?))],
        3 | 5 => {
            let old = call.host.read_u64(a)?;
            let new = call.host.read_u64(b)?;
            call.host.write_u64(a, new)?;
            if index == 3 {
                vec![(RETAIN, strip(new)), (RELEASE, strip(old))]
            } else {
                vec![(RELEASE, strip(old))]
            }
        }
        _ => return witness(state, call, index, true),
    };
    let result = (index != 1).then_some(a);
    refcount_ops(state, call, true, result, &ops)
}

/// `getEnumTagSinglePayloadImpl` for an 8-byte pointer payload.
fn enum_tag(host: &dyn SwiftHost, value: u64, empty_cases: u32) -> Result<u32, String> {
    pointer_enum_tag(host, value, 8, empty_cases)
}

/// `getEnumTagSinglePayloadImpl` for a payload of `size` bytes whose extra
/// inhabitants are those of the pointer in its first word.
pub(super) fn pointer_enum_tag(
    host: &dyn SwiftHost,
    value: u64,
    size: u64,
    empty_cases: u32,
) -> Result<u32, String> {
    if empty_cases > POINTER_EXTRA_INHABITANTS {
        // One extra tag byte follows the payload.
        let tag = host
            .read(value + size, 1)
            .ok_or_else(|| format!("Swift enum tag outside mapped memory at {:#x}.", value + size))?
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
    store_pointer_enum_tag(host, value, 8, which_case, empty_cases)
}

/// `storeEnumTagSinglePayloadImpl` for a payload of `size` bytes whose extra
/// inhabitants are those of the pointer in its first word.
pub(super) fn store_pointer_enum_tag(
    host: &mut dyn SwiftHost,
    value: u64,
    size: u64,
    which_case: u32,
    empty_cases: u32,
) -> Result<(), String> {
    let tag_bytes = empty_cases > POINTER_EXTRA_INHABITANTS;
    if which_case <= POINTER_EXTRA_INHABITANTS {
        if tag_bytes {
            host.write(value + size, &[0])?;
        }
        if which_case != 0 {
            host.write_u64(value, u64::from(which_case - 1))?;
        }
        return Ok(());
    }
    let case_index = which_case - 1 - POINTER_EXTRA_INHABITANTS;
    host.write_u64(value, u64::from(case_index))?;
    if tag_bytes {
        host.write(value + size, &[1])?;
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

    /// Guest address of the fake heap destroyer of [`METADATA`].
    const DESTROYER: u64 = 0x9e00_0000;

    /// Maps native Swift class metadata, preceded by [`DESTROYER`] and the value
    /// witness table slot.
    fn class_metadata(host: &mut TestHost) {
        let mut class = vec![0_u8; 96];
        class[0..8].copy_from_slice(&DESTROYER.to_le_bytes());
        class[16..24].copy_from_slice(&0x9200_0000_u64.to_le_bytes()); // isa
        class[48..56].copy_from_slice(&2_u64.to_le_bytes()); // stable Swift ABI bit
        class[56..60].copy_from_slice(&CLASS_USES_SWIFT_REFCOUNTING.to_le_bytes());
        host.map(METADATA - 16, &class);
    }

    /// Maps a native Swift class metadata and an instance with the given refcount.
    fn native_object(host: &mut TestHost, bits: u64) {
        class_metadata(host);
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

        // The last release marks the object deiniting and calls its destroyer.
        let (result, _, _, host) = run("_swift_release", &[OBJECT], |_, host| {
            native_object(host, 3);
        });
        assert_eq!(result.unwrap(), DESTROYER);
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
        assert!(host.freed.is_empty());
        // Dealloc drops the strong references' implicit unowned reference.
        assert_eq!(host.read_u64(object + 8).unwrap(), 3 | IS_DEINITING);
        dealloc_object(&mut state, &mut host, object).unwrap();
        assert!(!state.runtime.allocations.contains_key(&object));
        assert_eq!(host.freed, [object]);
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
            ("_$sBbWV", BRIDGE_WITNESSES),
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

    /// Runs another import on the same state and host, as guest code would.
    fn invoke(
        state: &mut SwiftState,
        host: &mut TestHost,
        name: &str,
        x: &mut [u64; 32],
    ) -> Result<u64, String> {
        let mut v = [[0; 16]; 32];
        state
            .call(&mut SwiftCall {
                name,
                x,
                v: &mut v,
                sp: 0,
                tid: 0,
                host,
            })
            .unwrap_or_else(|| Err(format!("No Swift handler for {name}.")))
    }

    /// Calls `name` with `args`, returning to 0x5000.
    fn invoke_with(
        state: &mut SwiftState,
        host: &mut TestHost,
        name: &str,
        x: &mut [u64; 32],
        args: &[u64],
    ) -> Result<u64, String> {
        x[..args.len()].copy_from_slice(args);
        x[30] = 0x5000;
        invoke(state, host, name, x)
    }

    const SLOTS: u64 = 0x9a00_0000;

    /// A runtime with [`METADATA`] mapped and `count` objects of that class.
    fn heap(count: usize) -> (SwiftState, TestHost, Vec<u64>) {
        let (mut state, data) = SwiftState::install().unwrap();
        let mut host = TestHost::new(data);
        class_metadata(&mut host);
        host.map(SLOTS, &[0; 64]);
        let objects = (0..count)
            .map(|_| allocate(&mut state, &mut host, METADATA, 32, 7).unwrap())
            .collect();
        (state, host, objects)
    }

    fn refcount(host: &TestHost, object: u64) -> u64 {
        host.read_u64(object + 8).unwrap()
    }

    /// Releases the last strong reference of `object` and runs its fake destroyer
    /// through `swift_deallocClassInstance` back to the release's caller.
    fn release_to_zero(state: &mut SwiftState, host: &mut TestHost, object: u64) {
        let mut x = [0; 32];
        assert_eq!(
            invoke_with(state, host, "_swift_release", &mut x, &[object]).unwrap(),
            DESTROYER
        );
        let destroyer_return = x[30];
        invoke_with(
            state,
            host,
            "_swift_deallocClassInstance",
            &mut x,
            &[object, 32, 7],
        )
        .unwrap();
        x[30] = destroyer_return;
        assert_eq!(resume(state, host, &mut x).unwrap(), 0x5000);
    }

    #[test]
    fn last_release_runs_the_destroyer_which_deallocates_and_frees() {
        let (mut state, mut host, objects) = heap(1);
        let object = objects[0];
        let mut x = [0; 32];
        x[0] = object;
        x[9] = 0x99;
        x[20] = 0x2020;
        x[30] = 0x1234;
        let pc = invoke(&mut state, &mut host, "_swift_release", &mut x).unwrap();
        assert_eq!(pc, DESTROYER);
        assert_eq!(
            [x[0], x[20], x[30]],
            [object, object, SWIFT_CONTINUATION_RETURN],
            "the destroyer gets self in x20"
        );
        assert_eq!(refcount(&host, object), 3 | IS_DEINITING);
        assert!(host.freed.is_empty());

        // The destroyer runs deinit, clobbering scratch registers, then deallocates.
        x[9] = 0;
        let ret = DESTROYER + 0x40;
        [x[0], x[1], x[2], x[30]] = [object, 32, 7, ret];
        let pc = invoke(&mut state, &mut host, "_swift_deallocClassInstance", &mut x).unwrap();
        assert_eq!(pc, ret);
        assert_eq!(host.freed, [object]);
        assert!(state.runtime.allocations.is_empty());

        // Returning to the release restores the caller's registers.
        x[30] = SWIFT_CONTINUATION_RETURN;
        assert_eq!(resume(&mut state, &mut host, &mut x).unwrap(), 0x1234);
        assert_eq!([x[0], x[9], x[20], x[30]], [object, 0x99, 0x2020, 0x1234]);
    }

    #[test]
    fn releases_inside_deinit_nest_and_free_each_object() {
        let (mut state, mut host, objects) = heap(2);
        let [a, b] = [objects[0], objects[1]];
        let mut x = [0; 32];
        x[20] = 0x2020;
        assert_eq!(
            invoke_with(&mut state, &mut host, "_swift_release", &mut x, &[a]).unwrap(),
            DESTROYER
        );

        // deinit may retain and release self without deallocating it twice.
        invoke_with(&mut state, &mut host, "_swift_retain", &mut x, &[a]).unwrap();
        assert_eq!(refcount(&host, a), 3 | IS_DEINITING | STRONG_ONE);
        assert_eq!(
            invoke_with(&mut state, &mut host, "_swift_release", &mut x, &[a]).unwrap(),
            0x5000
        );
        assert_eq!(refcount(&host, a), 3 | IS_DEINITING);

        // Destroying a stored property drops the last reference to `b`.
        assert_eq!(x[20], a);
        assert_eq!(
            invoke_with(&mut state, &mut host, "_swift_release", &mut x, &[b]).unwrap(),
            DESTROYER
        );
        assert_eq!(x[20], b);
        invoke_with(
            &mut state,
            &mut host,
            "_swift_deallocClassInstance",
            &mut x,
            &[b, 32, 7],
        )
        .unwrap();
        x[30] = SWIFT_CONTINUATION_RETURN;
        assert_eq!(resume(&mut state, &mut host, &mut x).unwrap(), 0x5000);
        assert_eq!(
            x[20], a,
            "the inner release restores the outer destroyer's self"
        );
        assert_eq!(host.freed, [b]);

        invoke_with(
            &mut state,
            &mut host,
            "_swift_deallocClassInstance",
            &mut x,
            &[a, 32, 7],
        )
        .unwrap();
        x[30] = SWIFT_CONTINUATION_RETURN;
        assert_eq!(resume(&mut state, &mut host, &mut x).unwrap(), 0x5000);
        assert_eq!(x[20], 0x2020);
        assert_eq!(host.freed, [b, a]);
        assert!(state.runtime.allocations.is_empty());
    }

    #[test]
    fn native_value_witness_destroy_runs_the_destroyer_and_continues() {
        let (mut state, mut host, objects) = heap(1);
        let object = objects[0];
        host.write_u64(SLOTS, object).unwrap();
        let mut x = [0; 32];
        assert_eq!(
            invoke_with(
                &mut state,
                &mut host,
                "_$sBoWV.destroy",
                &mut x,
                &[SLOTS, 0]
            )
            .unwrap(),
            DESTROYER
        );
        invoke_with(
            &mut state,
            &mut host,
            "_swift_deallocClassInstance",
            &mut x,
            &[object, 32, 7],
        )
        .unwrap();
        x[30] = SWIFT_CONTINUATION_RETURN;
        assert_eq!(resume(&mut state, &mut host, &mut x).unwrap(), 0x5000);
        assert_eq!(host.freed, [object]);
    }

    #[test]
    fn weak_references_read_nil_once_the_object_deinits() {
        let (mut state, mut host, objects) = heap(1);
        let object = objects[0];
        let mut x = [0; 32];
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakInit",
            &mut x,
            &[SLOTS, object],
        )
        .unwrap();
        assert_eq!(x[0], SLOTS, "swift_weakInit returns the reference");
        let value = host.read_u64(SLOTS).unwrap();
        assert_eq!(value & NATIVE_WEAK_MARKER, NATIVE_WEAK_MARKER);
        let entry = value & !NATIVE_WEAK_MARKER;
        assert_eq!(host.read_u64(entry).unwrap(), object);
        assert_eq!(
            refcount(&host, object),
            3,
            "weak references leave the inline bits"
        );

        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakCopyInit",
            &mut x,
            &[SLOTS + 8, SLOTS],
        )
        .unwrap();
        assert_eq!(x[0], SLOTS + 8);
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakRetainCount",
            &mut x,
            &[object],
        )
        .unwrap();
        assert_eq!(x[0], 2);

        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakLoadStrong",
            &mut x,
            &[SLOTS],
        )
        .unwrap();
        assert_eq!(x[0], object);
        assert_eq!(refcount(&host, object), 3 | STRONG_ONE);
        invoke_with(&mut state, &mut host, "_swift_release", &mut x, &[object]).unwrap();

        // Weak loads read nil as soon as deinit starts.
        assert_eq!(
            invoke_with(&mut state, &mut host, "_swift_release", &mut x, &[object]).unwrap(),
            DESTROYER
        );
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakLoadStrong",
            &mut x,
            &[SLOTS],
        )
        .unwrap();
        assert_eq!(x[0], 0);
        // Forming a weak reference to a deiniting object stores nil.
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakInit",
            &mut x,
            &[SLOTS + 16, object],
        )
        .unwrap();
        assert_eq!(host.read_u64(SLOTS + 16).unwrap(), 0);
        invoke_with(
            &mut state,
            &mut host,
            "_swift_deallocClassInstance",
            &mut x,
            &[object, 32, 7],
        )
        .unwrap();
        x[30] = SWIFT_CONTINUATION_RETURN;
        resume(&mut state, &mut host, &mut x).unwrap();
        assert_eq!(host.freed, [object], "the side table outlives the object");

        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakTakeStrong",
            &mut x,
            &[SLOTS + 8],
        )
        .unwrap();
        assert_eq!(x[0], 0);
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakDestroy",
            &mut x,
            &[SLOTS],
        )
        .unwrap();
        assert_eq!(host.freed, [object, entry]);
        assert!(state.runtime.side_tables.is_empty());
        assert!(state.runtime.side_table_of.is_empty());
    }

    #[test]
    fn weak_assignments_move_references_between_objects() {
        let (mut state, mut host, objects) = heap(2);
        let [a, b] = [objects[0], objects[1]];
        let weak_count = |state: &SwiftState, object: u64| {
            state.runtime.side_tables[&state.runtime.side_table_of[&object]].weak
        };
        let mut x = [0; 32];
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakInit",
            &mut x,
            &[SLOTS, a],
        )
        .unwrap();
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakAssign",
            &mut x,
            &[SLOTS, b],
        )
        .unwrap();
        assert_eq!(x[0], SLOTS);
        assert_eq!([weak_count(&state, a), weak_count(&state, b)], [0, 1]);

        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakInit",
            &mut x,
            &[SLOTS + 8, 0],
        )
        .unwrap();
        assert_eq!(host.read_u64(SLOTS + 8).unwrap(), 0);
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakCopyAssign",
            &mut x,
            &[SLOTS + 8, SLOTS],
        )
        .unwrap();
        assert_eq!(weak_count(&state, b), 2);
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakTakeAssign",
            &mut x,
            &[SLOTS, SLOTS + 8],
        )
        .unwrap();
        assert_eq!(weak_count(&state, b), 1);
        assert_eq!(host.read_u64(SLOTS + 8).unwrap(), 0);
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakTakeInit",
            &mut x,
            &[SLOTS + 16, SLOTS],
        )
        .unwrap();
        assert_eq!(weak_count(&state, b), 1);
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakLoadStrong",
            &mut x,
            &[SLOTS + 16],
        )
        .unwrap();
        assert_eq!(x[0], b);

        // A dead weak reference copies as nil.
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakInit",
            &mut x,
            &[SLOTS + 24, a],
        )
        .unwrap();
        release_to_zero(&mut state, &mut host, a);
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakCopyInit",
            &mut x,
            &[SLOTS + 32, SLOTS + 24],
        )
        .unwrap();
        assert_eq!(host.read_u64(SLOTS + 32).unwrap(), 0);
    }

    #[test]
    fn unknown_object_weak_references_retain_objective_c_objects_through_the_simulator() {
        const OBJC: u64 = 0x9c00_0000;
        let (mut state, mut host, objects) = heap(1);
        host.map(OBJC, &0x9d00_0000_u64.to_le_bytes());
        host.map(0x9d00_0000, &[0; 64]);
        let mut x = [0; 32];
        invoke_with(
            &mut state,
            &mut host,
            "_swift_unknownObjectWeakInit",
            &mut x,
            &[SLOTS, OBJC],
        )
        .unwrap();
        assert_eq!(host.read_u64(SLOTS).unwrap(), OBJC);
        let pc = invoke_with(
            &mut state,
            &mut host,
            "_swift_unknownObjectWeakLoadStrong",
            &mut x,
            &[SLOTS],
        )
        .unwrap();
        assert_eq!(pc, state.runtime.unknown_retain);
        x[30] = SWIFT_CONTINUATION_RETURN;
        assert_eq!(resume(&mut state, &mut host, &mut x).unwrap(), 0x5000);
        assert_eq!(x[0], OBJC);

        // Native objects use the side table.
        let object = objects[0];
        invoke_with(
            &mut state,
            &mut host,
            "_swift_unknownObjectWeakAssign",
            &mut x,
            &[SLOTS, object],
        )
        .unwrap();
        assert_ne!(host.read_u64(SLOTS).unwrap() & NATIVE_WEAK_MARKER, 0);
        release_to_zero(&mut state, &mut host, object);
        invoke_with(
            &mut state,
            &mut host,
            "_swift_unknownObjectWeakLoadStrong",
            &mut x,
            &[SLOTS],
        )
        .unwrap();
        assert_eq!(x[0], 0);
    }

    #[test]
    fn unowned_references_keep_memory_and_fail_after_deinit() {
        let (mut state, mut host, objects) = heap(1);
        let object = objects[0];
        let mut x = [0; 32];
        invoke_with(
            &mut state,
            &mut host,
            "_swift_unownedRetain",
            &mut x,
            &[object],
        )
        .unwrap();
        assert_eq!(x[0], object);
        assert_eq!(refcount(&host, object), 5);
        invoke_with(
            &mut state,
            &mut host,
            "_swift_unownedCheck",
            &mut x,
            &[object],
        )
        .unwrap();
        invoke_with(
            &mut state,
            &mut host,
            "_swift_unownedRetainStrong",
            &mut x,
            &[object],
        )
        .unwrap();
        assert_eq!(refcount(&host, object), 5 | STRONG_ONE);
        invoke_with(&mut state, &mut host, "_swift_release", &mut x, &[object]).unwrap();
        invoke_with(
            &mut state,
            &mut host,
            "_swift_unownedRetainCount",
            &mut x,
            &[object],
        )
        .unwrap();
        assert_eq!(x[0], 1);

        release_to_zero(&mut state, &mut host, object);
        assert!(
            host.freed.is_empty(),
            "the unowned reference keeps the memory"
        );
        assert_eq!(refcount(&host, object), 3 | IS_DEINITING);
        for name in ["_swift_unownedCheck", "_swift_unownedRetainStrong"] {
            let error = invoke_with(&mut state, &mut host, name, &mut x, &[object]).unwrap_err();
            assert!(
                error.contains("Attempted to read an unowned reference but object"),
                "{error}"
            );
        }
        invoke_with(
            &mut state,
            &mut host,
            "_swift_unownedRelease",
            &mut x,
            &[object],
        )
        .unwrap();
        assert_eq!(host.freed, [object]);
        assert!(state.runtime.allocations.is_empty());

        // The strong references' implicit unowned reference cannot be released.
        let (mut state, mut host, objects) = heap(1);
        let object = objects[0];
        let error = invoke_with(
            &mut state,
            &mut host,
            "_swift_unownedRelease",
            &mut x,
            &[object],
        )
        .unwrap_err();
        assert!(error.contains("over-released"), "{error}");
        invoke_with(
            &mut state,
            &mut host,
            "_swift_unownedRetain_n",
            &mut x,
            &[object, 3],
        )
        .unwrap();
        invoke_with(
            &mut state,
            &mut host,
            "_swift_unownedRelease_n",
            &mut x,
            &[object, 2],
        )
        .unwrap();
        assert_eq!(refcount(&host, object), 5);
        invoke_with(
            &mut state,
            &mut host,
            "_swift_unownedRetainStrongAndRelease",
            &mut x,
            &[object],
        )
        .unwrap();
        assert_eq!(refcount(&host, object), 3 | STRONG_ONE);
    }

    #[test]
    fn unknown_object_unowned_references() {
        const OBJC: u64 = 0x9c00_0000;
        let (mut state, mut host, objects) = heap(1);
        let object = objects[0];
        host.map(OBJC, &0x9d00_0000_u64.to_le_bytes());
        host.map(0x9d00_0000, &[0; 64]);
        let mut x = [0; 32];
        let mut op = |state: &mut SwiftState, host: &mut TestHost, name: &str, args: &[u64]| {
            let name = format!("_swift_unknownObjectUnowned{name}");
            invoke_with(state, host, &name, &mut x, args).map(|pc| (pc, x[0]))
        };
        assert_eq!(
            op(&mut state, &mut host, "Init", &[SLOTS, object])
                .unwrap()
                .1,
            SLOTS
        );
        assert_eq!(refcount(&host, object), 5);
        assert_eq!(
            op(&mut state, &mut host, "LoadStrong", &[SLOTS]).unwrap().1,
            object
        );
        assert_eq!(refcount(&host, object), 5 | STRONG_ONE);
        op(&mut state, &mut host, "CopyInit", &[SLOTS + 8, SLOTS]).unwrap();
        assert_eq!(refcount(&host, object), 7 | STRONG_ONE);
        op(&mut state, &mut host, "Destroy", &[SLOTS + 8]).unwrap();
        assert_eq!(
            op(&mut state, &mut host, "IsEqual", &[SLOTS, object])
                .unwrap()
                .1,
            1
        );
        assert_eq!(
            op(&mut state, &mut host, "TakeStrong", &[SLOTS]).unwrap().1,
            object
        );
        assert_eq!(refcount(&host, object), 3 | (2 * STRONG_ONE));

        // Objective-C objects are plain pointers retained by the simulator.
        op(&mut state, &mut host, "Init", &[SLOTS, OBJC]).unwrap();
        op(&mut state, &mut host, "Init", &[SLOTS + 8, 0]).unwrap();
        op(&mut state, &mut host, "Assign", &[SLOTS + 8, OBJC]).unwrap();
        let (pc, _) = op(&mut state, &mut host, "LoadStrong", &[SLOTS]).unwrap();
        assert_eq!(pc, state.runtime.unknown_retain);
        let mut x = [0; 32];
        x[30] = SWIFT_CONTINUATION_RETURN;
        assert_eq!(resume(&mut state, &mut host, &mut x).unwrap(), 0x5000);
        assert_eq!(x[0], OBJC);

        // Loading an unowned reference to a deinited object fails.
        invoke_with(
            &mut state,
            &mut host,
            "_swift_unknownObjectUnownedInit",
            &mut x,
            &[SLOTS, object],
        )
        .unwrap();
        invoke_with(
            &mut state,
            &mut host,
            "_swift_release_n",
            &mut x,
            &[object, 2],
        )
        .unwrap();
        release_to_zero(&mut state, &mut host, object);
        let error = invoke_with(
            &mut state,
            &mut host,
            "_swift_unknownObjectUnownedLoadStrong",
            &mut x,
            &[SLOTS],
        )
        .unwrap_err();
        assert!(error.contains("already deallocated"), "{error}");
        invoke_with(
            &mut state,
            &mut host,
            "_swift_unknownObjectUnownedDestroy",
            &mut x,
            &[SLOTS],
        )
        .unwrap();
        assert_eq!(host.freed, [object]);
    }

    #[test]
    fn immortal_objects_are_never_destroyed_or_freed() {
        let immortal = IMMORTAL_MASK | USE_SLOW_RC;
        let (mut state, mut host, _) = heap(0);
        native_object(&mut host, immortal);
        state.runtime.allocations.insert(OBJECT, OBJECT);
        let mut x = [0; 32];
        for name in [
            "_swift_release",
            "_swift_unownedRetain",
            "_swift_unownedRelease",
            "_swift_deallocClassInstance",
        ] {
            assert_eq!(
                invoke_with(&mut state, &mut host, name, &mut x, &[OBJECT]).unwrap(),
                0x5000
            );
        }
        invoke_with(
            &mut state,
            &mut host,
            "_swift_release_n",
            &mut x,
            &[OBJECT, 5],
        )
        .unwrap();
        assert_eq!(bits(&host), immortal);
        assert!(host.freed.is_empty());
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakInit",
            &mut x,
            &[SLOTS, OBJECT],
        )
        .unwrap();
        invoke_with(
            &mut state,
            &mut host,
            "_swift_weakLoadStrong",
            &mut x,
            &[SLOTS],
        )
        .unwrap();
        assert_eq!(x[0], OBJECT);
        invoke_with(
            &mut state,
            &mut host,
            "_swift_isUniquelyReferenced_nonNull_native",
            &mut x,
            &[OBJECT],
        )
        .unwrap();
        assert_eq!(x[0], 0, "immortal objects are never unique");
    }

    #[test]
    fn uniqueness_and_reference_count_queries() {
        const OBJC: u64 = 0x9c00_0000;
        let query = |name: &str, object: u64, refcount: u64| {
            run(name, &[object], |_, host| {
                native_object(host, refcount);
                host.map(OBJC, &0x9d00_0000_u64.to_le_bytes());
                host.map(0x9d00_0000, &[0; 64]);
            })
            .1[0]
        };
        for name in [
            "_swift_isUniquelyReferenced_nonNull_native",
            "_swift_isUniquelyReferenced_native",
            "_swift_isUniquelyReferenced_nonNull",
            "_swift_isUniquelyReferenced",
            "_swift_isUniquelyReferencedNonObjC",
            "_swift_isUniquelyReferencedNonObjC_nonNull",
        ] {
            assert_eq!(query(name, OBJECT, 3), 1, "{name}");
            assert_eq!(query(name, OBJECT, 3 | STRONG_ONE), 0, "{name}");
        }
        assert_eq!(query("_swift_isUniquelyReferenced_native", 0, 3), 0);
        assert_eq!(query("_swift_isUniquelyReferenced_nonNull", OBJC, 3), 0);
        let bridge = "_swift_isUniquelyReferencedNonObjC_nonNull_bridgeObject";
        assert_eq!(query(bridge, OBJECT | 0x1000_0000_0000_0000, 3), 1);
        assert_eq!(query(bridge, OBJC | BRIDGE_OBJC_BIT, 3), 0);
        assert_eq!(query("_swift_retainCount", OBJECT, 3 | STRONG_ONE), 2);
        assert_eq!(query("_swift_unownedRetainCount", OBJECT, 5), 1);
        assert_eq!(query("_swift_isDeallocating", OBJECT, 3 | IS_DEINITING), 1);
        assert_eq!(query("_swift_isDeallocating", OBJECT, 3), 0);

        let (_, x, _, host) = run("_swift_retain_n", &[OBJECT, 3], |_, host| {
            native_object(host, 3);
        });
        assert_eq!([x[0], bits(&host)], [OBJECT, 3 | (3 * STRONG_ONE)]);
        let (result, _, _, host) = run("_swift_release_n", &[OBJECT, 2], |_, host| {
            native_object(host, 3 | (3 * STRONG_ONE));
        });
        assert_eq!(result.unwrap(), 0x1234);
        assert_eq!(bits(&host), 3 | STRONG_ONE);
        let (result, _, _, _) = run("_swift_release_n", &[OBJECT, 2], |_, host| {
            native_object(host, 3 | STRONG_ONE);
        });
        assert_eq!(result.unwrap(), DESTROYER);
        let (result, _, _, _) = run("_swift_release_n", &[OBJECT, 3], |_, host| {
            native_object(host, 3 | STRONG_ONE);
        });
        assert!(result.unwrap_err().contains("over-released"));
    }

    #[test]
    fn host_destroyers_free_boxes_and_array_storage() {
        const TYPE: u64 = 0x9300_0010;
        const VWT: u64 = 0x9400_0000;
        const DESTROY: u64 = 0x9500_0000;
        let (result, x, mut state, mut host) = run("_swift_allocBox", &[TYPE], |_, host| {
            let mut vwt = vec![0_u8; VWT_BYTES];
            vwt[8..16].copy_from_slice(&DESTROY.to_le_bytes());
            vwt[64..72].copy_from_slice(&8_u64.to_le_bytes());
            vwt[80..84].copy_from_slice(&7_u32.to_le_bytes());
            host.map(VWT, &vwt);
            host.map(TYPE - 8, &VWT.to_le_bytes());
        });
        result.unwrap();
        let object = x[0];
        let mut x = [0; 32];
        let pc = invoke_with(&mut state, &mut host, "_swift_release", &mut x, &[object]).unwrap();
        assert_eq!(pc, state.runtime.box_destroy);
        assert_eq!(x[20], object);
        // The box destroyer destroys the value, then deallocates the box.
        assert_eq!(
            invoke(&mut state, &mut host, BOX_DESTROY, &mut x).unwrap(),
            DESTROY
        );
        assert_eq!(x[0], object + 16);
        assert_eq!(
            resume(&mut state, &mut host, &mut x).unwrap(),
            SWIFT_CONTINUATION_RETURN
        );
        assert_eq!(host.freed, [object]);
        assert_eq!(resume(&mut state, &mut host, &mut x).unwrap(), 0x5000);

        // Host-allocated array storage is freed by its destroyer.
        let empty = state.data_symbol("__swiftEmptyArrayStorage").unwrap();
        let metadata = host.read_u64(empty).unwrap();
        let buffer = abi::alloc_object(&mut host, metadata, 48).unwrap();
        let pc = invoke_with(&mut state, &mut host, "_swift_release", &mut x, &[buffer]).unwrap();
        let destroyer = state.stubs[&pc];
        assert_eq!(destroyer, "_$ss23_ContiguousArrayStorageCfD");
        assert_eq!(
            invoke(&mut state, &mut host, destroyer, &mut x).unwrap(),
            SWIFT_CONTINUATION_RETURN
        );
        assert_eq!(host.freed, [object, buffer]);
        assert_eq!(resume(&mut state, &mut host, &mut x).unwrap(), 0x5000);
        // The empty array is immortal.
        assert_eq!(
            invoke_with(&mut state, &mut host, "_swift_release", &mut x, &[empty]).unwrap(),
            0x5000
        );
    }
}
